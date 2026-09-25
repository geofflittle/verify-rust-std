//! The string Pattern API.
//!
//! The Pattern API provides a generic mechanism for using different pattern
//! types when searching through a string.
//!
//! For more details, see the traits [`Pattern`], [`Searcher`],
//! [`ReverseSearcher`], and [`DoubleEndedSearcher`].
//!
//! Although this API is unstable, it is exposed via stable APIs on the
//! [`str`] type.
//!
//! # Examples
//!
//! [`Pattern`] is [implemented][pattern-impls] in the stable API for
//! [`&str`][`str`], [`char`], slices of [`char`], and functions and closures
//! implementing `FnMut(char) -> bool`.
//!
//! ```
//! let s = "Can you find a needle in a haystack?";
//!
//! // &str pattern
//! assert_eq!(s.find("you"), Some(4));
//! // char pattern
//! assert_eq!(s.find('n'), Some(2));
//! // array of chars pattern
//! assert_eq!(s.find(&['a', 'e', 'i', 'o', 'u']), Some(1));
//! // slice of chars pattern
//! assert_eq!(s.find(&['a', 'e', 'i', 'o', 'u'][..]), Some(1));
//! // closure pattern
//! assert_eq!(s.find(|c: char| c.is_ascii_punctuation()), Some(35));
//! ```
//!
//! [pattern-impls]: Pattern#implementors

#![unstable(
    feature = "pattern",
    reason = "API not fully fleshed out and ready to be stabilized",
    issue = "27721"
)]

#[cfg(all(target_arch = "x86_64", any(kani, target_feature = "sse2")))]
use safety::{loop_invariant, requires};

use crate::cmp::Ordering;
use crate::convert::TryInto as _;
#[cfg(kani)]
use crate::kani;
use crate::slice::memchr;
use crate::{cmp, fmt};

// Pattern

/// A string pattern.
///
/// A `Pattern` expresses that the implementing type
/// can be used as a string pattern for searching in a [`&str`][str].
///
/// For example, both `'a'` and `"aa"` are patterns that
/// would match at index `1` in the string `"baaaab"`.
///
/// The trait itself acts as a builder for an associated
/// [`Searcher`] type, which does the actual work of finding
/// occurrences of the pattern in a string.
///
/// Depending on the type of the pattern, the behavior of methods like
/// [`str::find`] and [`str::contains`] can change. The table below describes
/// some of those behaviors.
///
/// | Pattern type             | Match condition                           |
/// |--------------------------|-------------------------------------------|
/// | `&str`                   | is substring                              |
/// | `char`                   | is contained in string                    |
/// | `&[char]`                | any char in slice is contained in string  |
/// | `F: FnMut(char) -> bool` | `F` returns `true` for a char in string   |
/// | `&&str`                  | is substring                              |
/// | `&String`                | is substring                              |
///
/// # Examples
///
/// ```
/// // &str
/// assert_eq!("abaaa".find("ba"), Some(1));
/// assert_eq!("abaaa".find("bac"), None);
///
/// // char
/// assert_eq!("abaaa".find('a'), Some(0));
/// assert_eq!("abaaa".find('b'), Some(1));
/// assert_eq!("abaaa".find('c'), None);
///
/// // &[char; N]
/// assert_eq!("ab".find(&['b', 'a']), Some(0));
/// assert_eq!("abaaa".find(&['a', 'z']), Some(0));
/// assert_eq!("abaaa".find(&['c', 'd']), None);
///
/// // &[char]
/// assert_eq!("ab".find(&['b', 'a'][..]), Some(0));
/// assert_eq!("abaaa".find(&['a', 'z'][..]), Some(0));
/// assert_eq!("abaaa".find(&['c', 'd'][..]), None);
///
/// // FnMut(char) -> bool
/// assert_eq!("abcdef_z".find(|ch| ch > 'd' && ch < 'y'), Some(4));
/// assert_eq!("abcddd_z".find(|ch| ch > 'd' && ch < 'y'), None);
/// ```
pub trait Pattern: Sized {
    /// Associated searcher for this pattern
    type Searcher<'a>: Searcher<'a>;

    /// Constructs the associated searcher from
    /// `self` and the `haystack` to search in.
    fn into_searcher(self, haystack: &str) -> Self::Searcher<'_>;

    /// Checks whether the pattern matches anywhere in the haystack
    #[inline]
    fn is_contained_in(self, haystack: &str) -> bool {
        self.into_searcher(haystack).next_match().is_some()
    }

    /// Checks whether the pattern matches at the front of the haystack
    #[inline]
    fn is_prefix_of(self, haystack: &str) -> bool {
        matches!(self.into_searcher(haystack).next(), SearchStep::Match(0, _))
    }

    /// Checks whether the pattern matches at the back of the haystack
    #[inline]
    fn is_suffix_of<'a>(self, haystack: &'a str) -> bool
    where
        Self::Searcher<'a>: ReverseSearcher<'a>,
    {
        matches!(self.into_searcher(haystack).next_back(), SearchStep::Match(_, j) if haystack.len() == j)
    }

    /// Removes the pattern from the front of haystack, if it matches.
    #[inline]
    fn strip_prefix_of(self, haystack: &str) -> Option<&str> {
        if let SearchStep::Match(start, len) = self.into_searcher(haystack).next() {
            debug_assert_eq!(
                start, 0,
                "The first search step from Searcher \
                 must include the first character"
            );
            // SAFETY: `Searcher` is known to return valid indices.
            unsafe { Some(haystack.get_unchecked(len..)) }
        } else {
            None
        }
    }

    /// Removes the pattern from the back of haystack, if it matches.
    #[inline]
    fn strip_suffix_of<'a>(self, haystack: &'a str) -> Option<&'a str>
    where
        Self::Searcher<'a>: ReverseSearcher<'a>,
    {
        if let SearchStep::Match(start, end) = self.into_searcher(haystack).next_back() {
            debug_assert_eq!(
                end,
                haystack.len(),
                "The first search step from ReverseSearcher \
                 must include the last character"
            );
            // SAFETY: `Searcher` is known to return valid indices.
            unsafe { Some(haystack.get_unchecked(..start)) }
        } else {
            None
        }
    }

    /// Returns the pattern as utf-8 bytes if possible.
    fn as_utf8_pattern(&self) -> Option<Utf8Pattern<'_>> {
        None
    }
}
/// Result of calling [`Pattern::as_utf8_pattern()`].
/// Can be used for inspecting the contents of a [`Pattern`] in cases
/// where the underlying representation can be represented as UTF-8.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum Utf8Pattern<'a> {
    /// Type returned by String and str types.
    StringPattern(&'a [u8]),
    /// Type returned by char types.
    CharPattern(char),
}

// Searcher

/// Result of calling [`Searcher::next()`] or [`ReverseSearcher::next_back()`].
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum SearchStep {
    /// Expresses that a match of the pattern has been found at
    /// `haystack[a..b]`.
    Match(usize, usize),
    /// Expresses that `haystack[a..b]` has been rejected as a possible match
    /// of the pattern.
    ///
    /// Note that there might be more than one `Reject` between two `Match`es,
    /// there is no requirement for them to be combined into one.
    Reject(usize, usize),
    /// Expresses that every byte of the haystack has been visited, ending
    /// the iteration.
    Done,
}

/// A searcher for a string pattern.
///
/// This trait provides methods for searching for non-overlapping
/// matches of a pattern starting from the front (left) of a string.
///
/// It will be implemented by associated `Searcher`
/// types of the [`Pattern`] trait.
///
/// The trait is marked unsafe because the indices returned by the
/// [`next()`][Searcher::next] methods are required to lie on valid utf8
/// boundaries in the haystack. This enables consumers of this trait to
/// slice the haystack without additional runtime checks.
pub unsafe trait Searcher<'a> {
    /// Getter for the underlying string to be searched in
    ///
    /// Will always return the same [`&str`][str].
    fn haystack(&self) -> &'a str;

    /// Performs the next search step starting from the front.
    ///
    /// - Returns [`Match(a, b)`][SearchStep::Match] if `haystack[a..b]` matches
    ///   the pattern.
    /// - Returns [`Reject(a, b)`][SearchStep::Reject] if `haystack[a..b]` can
    ///   not match the pattern, even partially.
    /// - Returns [`Done`][SearchStep::Done] if every byte of the haystack has
    ///   been visited.
    ///
    /// The stream of [`Match`][SearchStep::Match] and
    /// [`Reject`][SearchStep::Reject] values up to a [`Done`][SearchStep::Done]
    /// will contain index ranges that are adjacent, non-overlapping,
    /// covering the whole haystack, and laying on utf8 boundaries.
    ///
    /// A [`Match`][SearchStep::Match] result needs to contain the whole matched
    /// pattern, however [`Reject`][SearchStep::Reject] results may be split up
    /// into arbitrary many adjacent fragments. Both ranges may have zero length.
    ///
    /// As an example, the pattern `"aaa"` and the haystack `"cbaaaaab"`
    /// might produce the stream
    /// `[Reject(0, 1), Reject(1, 2), Match(2, 5), Reject(5, 8)]`
    fn next(&mut self) -> SearchStep;

    /// Finds the next [`Match`][SearchStep::Match] result. See [`next()`][Searcher::next].
    ///
    /// Unlike [`next()`][Searcher::next], there is no guarantee that the returned ranges
    /// of this and [`next_reject`][Searcher::next_reject] will overlap. This will return
    /// `(start_match, end_match)`, where start_match is the index of where
    /// the match begins, and end_match is the index after the end of the match.
    #[inline]
    fn next_match(&mut self) -> Option<(usize, usize)> {
        #[allow(unused_assignments)]
        let mut step = SearchStep::Done;
        #[safety::loop_invariant(step_inv::fwd(self, &on_entry(step_inv::snap(self)), false))]
        #[cfg_attr(kani, kani::loop_modifies(step_inv::w1(self), step_inv::w2(self), &step))]
        loop {
            step = self.next();
            match step {
                SearchStep::Match(a, b) => return Some((a, b)),
                SearchStep::Done => return None,
                _ => continue,
            }
        }
    }

    /// Finds the next [`Reject`][SearchStep::Reject] result. See [`next()`][Searcher::next]
    /// and [`next_match()`][Searcher::next_match].
    ///
    /// Unlike [`next()`][Searcher::next], there is no guarantee that the returned ranges
    /// of this and [`next_match`][Searcher::next_match] will overlap.
    #[inline]
    fn next_reject(&mut self) -> Option<(usize, usize)> {
        #[allow(unused_assignments)]
        let mut step = SearchStep::Done;
        #[safety::loop_invariant(step_inv::fwd(self, &on_entry(step_inv::snap(self)), true))]
        #[cfg_attr(kani, kani::loop_modifies(step_inv::w1(self), step_inv::w2(self), &step))]
        loop {
            step = self.next();
            match step {
                SearchStep::Reject(a, b) => return Some((a, b)),
                SearchStep::Done => return None,
                _ => continue,
            }
        }
    }
}

#[cfg(kani)]
pub(crate) mod step_inv {
    use super::{CharSearcher, MultiCharEq, MultiCharEqSearcher};
    use crate::kani;

    pub(crate) type Snap = (*const u8, [usize; 6]);

    /// A haystack offset a harness names before the call, at which the invariant states the verdict
    /// of a character the loop has already passed.
    pub(crate) static mut WITNESS: usize = usize::MAX;

    /// Whether the pattern accepts the character the harness names at `WITNESS`, as the harness
    /// decodes it.
    pub(crate) static mut WITNESS_ACCEPTED: bool = false;

    /// The width of the character ending at `WITNESS`, as the harness decodes it.
    pub(crate) static mut WITNESS_WIDTH: usize = 0;

    pub(crate) trait StepInv {
        fn snap(&self) -> Snap;
        fn fwd(&self, e: &Snap, pv: bool) -> bool;
        fn bwd(&self, e: &Snap, pv: bool) -> bool;
        fn w1(&self) -> *const [u8];
        fn w2(&self) -> *const [u8];
    }

    impl<T: ?Sized> StepInv for T {
        default fn snap(&self) -> Snap {
            (crate::ptr::null(), [0; 6])
        }
        default fn fwd(&self, _e: &Snap, _pv: bool) -> bool {
            true
        }
        default fn bwd(&self, _e: &Snap, _pv: bool) -> bool {
            true
        }
        default fn w1(&self) -> *const [u8] {
            crate::ptr::slice_from_raw_parts(
                self as *const T as *const u8,
                crate::mem::size_of_val(self),
            )
        }
        default fn w2(&self) -> *const [u8] {
            crate::ptr::slice_from_raw_parts(self as *const T as *const u8, 0)
        }
    }

    impl<'a> StepInv for CharSearcher<'a> {
        fn snap(&self) -> Snap {
            (
                self.haystack as *const str as *const u8,
                [
                    self.haystack.len(),
                    self.finger,
                    self.finger_back,
                    self.needle as usize,
                    self.utf8_size as usize,
                    self.utf8_encoded[0] as usize
                        | (self.utf8_encoded[1] as usize) << 8
                        | (self.utf8_encoded[2] as usize) << 16
                        | (self.utf8_encoded[3] as usize) << 24,
                ],
            )
        }
        fn fwd(&self, e: &Snap, _pv: bool) -> bool {
            let bytes: &[u8] = unsafe { crate::mem::transmute(self.haystack) };
            let len = bytes.len();
            let p = self.haystack as *const str as *const u8;
            let f = self.finger;
            let fb = self.finger_back;
            let enc = self.utf8_encoded[0] as usize
                | (self.utf8_encoded[1] as usize) << 8
                | (self.utf8_encoded[2] as usize) << 16
                | (self.utf8_encoded[3] as usize) << 24;
            if !(p == e.0
                && len == e.1[0]
                && fb == e.1[2]
                && self.needle as usize == e.1[3]
                && self.utf8_size as usize == e.1[4]
                && enc == e.1[5]
                && e.1[1] <= f
                && f <= fb
                && fb <= len)
            {
                return false;
            }
            let f_boundary = f == 0 || f == len || (bytes[f] as i8) >= -0x40;
            let fb_boundary = fb == 0 || fb == len || (bytes[fb] as i8) >= -0x40;
            if !(f_boundary && fb_boundary) {
                return false;
            }
            let k = unsafe { WITNESS };
            if e.1[1] <= k && k < f && (k == 0 || (bytes[k] as i8) >= -0x40) {
                let w = self.utf8_size as usize;
                let passed = k + w <= f
                    && bytes[k] == self.utf8_encoded[0]
                    && (w < 2 || bytes[k + 1] == self.utf8_encoded[1])
                    && (w < 3 || bytes[k + 2] == self.utf8_encoded[2])
                    && (w < 4 || bytes[k + 3] == self.utf8_encoded[3]);
                if !passed {
                    return false;
                }
            }
            if f < len {
                let b0 = bytes[f];
                let w = if b0 < 0x80 {
                    1
                } else if b0 < 0xE0 {
                    2
                } else if b0 < 0xF0 {
                    3
                } else {
                    4
                };
                let mut ok = f + w <= len && (b0 < 0x80 || (b0 >= 0xC2 && b0 <= 0xF4));
                if ok && w >= 2 {
                    let b1 = bytes[f + 1];
                    ok = if b0 == 0xE0 {
                        b1 >= 0xA0 && b1 <= 0xBF
                    } else if b0 == 0xED {
                        b1 >= 0x80 && b1 <= 0x9F
                    } else if b0 == 0xF0 {
                        b1 >= 0x90 && b1 <= 0xBF
                    } else if b0 == 0xF4 {
                        b1 >= 0x80 && b1 <= 0x8F
                    } else {
                        (b1 as i8) < -0x40
                    };
                }
                if ok && w >= 3 {
                    ok = (bytes[f + 2] as i8) < -0x40;
                }
                if ok && w >= 4 {
                    ok = (bytes[f + 3] as i8) < -0x40;
                }
                if ok {
                    ok = f + w == len || (bytes[f + w] as i8) >= -0x40;
                }
                kani::assume(ok);
            }
            true
        }
        fn bwd(&self, e: &Snap, _pv: bool) -> bool {
            let bytes: &[u8] = unsafe { crate::mem::transmute(self.haystack) };
            let len = bytes.len();
            let p = self.haystack as *const str as *const u8;
            let f = self.finger;
            let fb = self.finger_back;
            let enc = self.utf8_encoded[0] as usize
                | (self.utf8_encoded[1] as usize) << 8
                | (self.utf8_encoded[2] as usize) << 16
                | (self.utf8_encoded[3] as usize) << 24;
            if !(p == e.0
                && len == e.1[0]
                && f == e.1[1]
                && self.needle as usize == e.1[3]
                && self.utf8_size as usize == e.1[4]
                && enc == e.1[5]
                && f <= fb
                && fb <= e.1[2]
                && e.1[2] <= len)
            {
                return false;
            }
            let f_boundary = f == 0 || f == len || (bytes[f] as i8) >= -0x40;
            let fb_boundary = fb == 0 || fb == len || (bytes[fb] as i8) >= -0x40;
            if !(f_boundary && fb_boundary) {
                return false;
            }
            let k = unsafe { WITNESS };
            if fb <= k && k < e.1[2] && (k == 0 || (bytes[k] as i8) >= -0x40) {
                let w = self.utf8_size as usize;
                let passed = k + w <= e.1[2]
                    && bytes[k] == self.utf8_encoded[0]
                    && (w < 2 || bytes[k + 1] == self.utf8_encoded[1])
                    && (w < 3 || bytes[k + 2] == self.utf8_encoded[2])
                    && (w < 4 || bytes[k + 3] == self.utf8_encoded[3]);
                if !passed {
                    return false;
                }
            }
            kani::assume(super::verify::utf8_character_ends_at(self.haystack, f, fb));
            true
        }
        fn w1(&self) -> *const [u8] {
            crate::ptr::slice_from_raw_parts(
                &self.finger as *const usize as *const u8,
                crate::mem::size_of::<usize>(),
            )
        }
        fn w2(&self) -> *const [u8] {
            crate::ptr::slice_from_raw_parts(
                &self.finger_back as *const usize as *const u8,
                crate::mem::size_of::<usize>(),
            )
        }
    }

    pub(crate) fn width(b0: u8) -> usize {
        if b0 < 0x80 {
            1
        } else if b0 < 0xE0 {
            2
        } else if b0 < 0xF0 {
            3
        } else {
            4
        }
    }

    pub(crate) fn char_ends_ok(bytes: &[u8], lo: usize, hi: usize) -> bool {
        let at = |w: usize| -> bool {
            if hi < lo + w {
                return false;
            }
            let k = hi - w;
            (k == 0 || (bytes[k] as i8) >= -0x40) && width(bytes[k]) == w && char_at_ok(bytes, k)
        };
        at(1) || at(2) || at(3) || at(4)
    }

    pub(crate) fn char_at_ok(bytes: &[u8], f: usize) -> bool {
        let len = bytes.len();
        let b0 = bytes[f];
        let w = if b0 < 0x80 {
            1
        } else if b0 < 0xE0 {
            2
        } else if b0 < 0xF0 {
            3
        } else {
            4
        };
        let mut ok = f + w <= len && (b0 < 0x80 || (b0 >= 0xC2 && b0 <= 0xF4));
        if ok && w >= 2 {
            let b1 = bytes[f + 1];
            ok = if b0 == 0xE0 {
                b1 >= 0xA0 && b1 <= 0xBF
            } else if b0 == 0xED {
                b1 >= 0x80 && b1 <= 0x9F
            } else if b0 == 0xF0 {
                b1 >= 0x90 && b1 <= 0xBF
            } else if b0 == 0xF4 {
                b1 >= 0x80 && b1 <= 0x8F
            } else {
                (b1 as i8) < -0x40
            };
        }
        if ok && w >= 3 {
            ok = (bytes[f + 2] as i8) < -0x40;
        }
        if ok && w >= 4 {
            ok = (bytes[f + 3] as i8) < -0x40;
        }
        if ok {
            ok = f + w == len || (bytes[f + w] as i8) >= -0x40;
        }
        ok
    }

    impl<'a, C: MultiCharEq> StepInv for MultiCharEqSearcher<'a, C> {
        fn snap(&self) -> Snap {
            let front = self.char_indices.front_offset;
            (
                self.haystack as *const str as *const u8,
                [self.haystack.len(), front, front + self.char_indices.iter.iter.len(), 0, 0, 0],
            )
        }
        fn fwd(&self, e: &Snap, pv: bool) -> bool {
            let bytes: &[u8] = unsafe { crate::mem::transmute(self.haystack) };
            let len = bytes.len();
            let p = self.haystack as *const str as *const u8;
            let f = self.char_indices.front_offset;
            let end = e.1[2];
            if !(p == e.0 && len == e.1[0] && e.1[1] <= f && f <= end && end <= len) {
                return false;
            }
            let lo = unsafe { crate::intrinsics::arith_offset(p, f as isize) };
            let hi = unsafe { crate::intrinsics::arith_offset(p, end as isize) };
            let gw = self.char_indices.iter.iter.kani_cursor();
            if !(gw[0] == lo && gw[1] == hi) {
                return false;
            }
            unsafe { self.char_indices.iter.iter.kani_set_cursor([lo, hi]) };
            if !(f == 0 || f == len || (bytes[f] as i8) >= -0x40) {
                return false;
            }
            let k = unsafe { WITNESS };
            if e.1[1] <= k && k < f && (k == 0 || (bytes[k] as i8) >= -0x40) {
                if !(char_at_ok(bytes, k)
                    && k + width(bytes[k]) <= f
                    && unsafe { WITNESS_ACCEPTED } == pv)
                {
                    return false;
                }
            }
            if f < end {
                kani::assume(char_at_ok(bytes, f));
            }
            true
        }
        fn bwd(&self, e: &Snap, pv: bool) -> bool {
            let bytes: &[u8] = unsafe { crate::mem::transmute(self.haystack) };
            let len = bytes.len();
            let p = self.haystack as *const str as *const u8;
            let f = self.char_indices.front_offset;
            let gw = self.char_indices.iter.iter.kani_cursor();
            let ha = gw[1] as usize;
            let pa = p as usize;
            if ha < pa {
                return false;
            }
            let b = ha - pa;
            if !(p == e.0 && len == e.1[0] && f == e.1[1] && f <= b && b <= e.1[2] && e.1[2] <= len)
            {
                return false;
            }
            let lo = unsafe { crate::intrinsics::arith_offset(p, f as isize) };
            let hi = unsafe { crate::intrinsics::arith_offset(p, b as isize) };
            if !(gw[0] == lo && gw[1] == hi) {
                return false;
            }
            unsafe { self.char_indices.iter.iter.kani_set_cursor([lo, hi]) };
            if !(b == 0 || b == len || (bytes[b] as i8) >= -0x40) {
                return false;
            }
            let k = unsafe { WITNESS };
            if b < k && k <= e.1[2] && (k == len || (bytes[k] as i8) >= -0x40) {
                let w = unsafe { WITNESS_WIDTH };
                if !(w > 0 && b + w <= k && unsafe { WITNESS_ACCEPTED } == pv) {
                    return false;
                }
            }
            if f < b {
                kani::assume(char_ends_ok(bytes, f, b));
            }
            true
        }
        fn w1(&self) -> *const [u8] {
            crate::ptr::slice_from_raw_parts(
                &self.char_indices as *const super::super::CharIndices<'a> as *const u8,
                crate::mem::size_of::<super::super::CharIndices<'a>>(),
            )
        }
        fn w2(&self) -> *const [u8] {
            crate::ptr::slice_from_raw_parts(&self.char_indices as *const _ as *const u8, 0)
        }
    }

    pub(crate) fn snap<T: ?Sized>(s: &T) -> Snap {
        s.snap()
    }
    pub(crate) fn fwd<T: ?Sized>(s: &T, e: &Snap, pv: bool) -> bool {
        s.fwd(e, pv)
    }
    pub(crate) fn bwd<T: ?Sized>(s: &T, e: &Snap, pv: bool) -> bool {
        s.bwd(e, pv)
    }
    pub(crate) fn w1<T: ?Sized>(s: &T) -> *const [u8] {
        s.w1()
    }
    pub(crate) fn w2<T: ?Sized>(s: &T) -> *const [u8] {
        s.w2()
    }
}

/// A reverse searcher for a string pattern.
///
/// This trait provides methods for searching for non-overlapping
/// matches of a pattern starting from the back (right) of a string.
///
/// It will be implemented by associated [`Searcher`]
/// types of the [`Pattern`] trait if the pattern supports searching
/// for it from the back.
///
/// The index ranges returned by this trait are not required
/// to exactly match those of the forward search in reverse.
///
/// For the reason why this trait is marked unsafe, see the
/// parent trait [`Searcher`].
pub unsafe trait ReverseSearcher<'a>: Searcher<'a> {
    /// Performs the next search step starting from the back.
    ///
    /// - Returns [`Match(a, b)`][SearchStep::Match] if `haystack[a..b]`
    ///   matches the pattern.
    /// - Returns [`Reject(a, b)`][SearchStep::Reject] if `haystack[a..b]`
    ///   can not match the pattern, even partially.
    /// - Returns [`Done`][SearchStep::Done] if every byte of the haystack
    ///   has been visited
    ///
    /// The stream of [`Match`][SearchStep::Match] and
    /// [`Reject`][SearchStep::Reject] values up to a [`Done`][SearchStep::Done]
    /// will contain index ranges that are adjacent, non-overlapping,
    /// covering the whole haystack, and laying on utf8 boundaries.
    ///
    /// A [`Match`][SearchStep::Match] result needs to contain the whole matched
    /// pattern, however [`Reject`][SearchStep::Reject] results may be split up
    /// into arbitrary many adjacent fragments. Both ranges may have zero length.
    ///
    /// As an example, the pattern `"aaa"` and the haystack `"cbaaaaab"`
    /// might produce the stream
    /// `[Reject(7, 8), Match(4, 7), Reject(1, 4), Reject(0, 1)]`.
    fn next_back(&mut self) -> SearchStep;

    /// Finds the next [`Match`][SearchStep::Match] result.
    /// See [`next_back()`][ReverseSearcher::next_back].
    #[inline]
    fn next_match_back(&mut self) -> Option<(usize, usize)> {
        #[allow(unused_assignments)]
        let mut step = SearchStep::Done;
        #[safety::loop_invariant(step_inv::bwd(self, &on_entry(step_inv::snap(self)), false))]
        #[cfg_attr(kani, kani::loop_modifies(step_inv::w1(self), step_inv::w2(self), &step))]
        loop {
            step = self.next_back();
            match step {
                SearchStep::Match(a, b) => return Some((a, b)),
                SearchStep::Done => return None,
                _ => continue,
            }
        }
    }

    /// Finds the next [`Reject`][SearchStep::Reject] result.
    /// See [`next_back()`][ReverseSearcher::next_back].
    #[inline]
    fn next_reject_back(&mut self) -> Option<(usize, usize)> {
        #[allow(unused_assignments)]
        let mut step = SearchStep::Done;
        #[safety::loop_invariant(step_inv::bwd(self, &on_entry(step_inv::snap(self)), true))]
        #[cfg_attr(kani, kani::loop_modifies(step_inv::w1(self), step_inv::w2(self), &step))]
        loop {
            step = self.next_back();
            match step {
                SearchStep::Reject(a, b) => return Some((a, b)),
                SearchStep::Done => return None,
                _ => continue,
            }
        }
    }
}

/// A marker trait to express that a [`ReverseSearcher`]
/// can be used for a [`DoubleEndedIterator`] implementation.
///
/// For this, the impl of [`Searcher`] and [`ReverseSearcher`] need
/// to follow these conditions:
///
/// - All results of `next()` need to be identical
///   to the results of `next_back()` in reverse order.
/// - `next()` and `next_back()` need to behave as
///   the two ends of a range of values, that is they
///   can not "walk past each other".
///
/// # Examples
///
/// `char::Searcher` is a `DoubleEndedSearcher` because searching for a
/// [`char`] only requires looking at one at a time, which behaves the same
/// from both ends.
///
/// `(&str)::Searcher` is not a `DoubleEndedSearcher` because
/// the pattern `"aa"` in the haystack `"aaa"` matches as either
/// `"[aa]a"` or `"a[aa]"`, depending on which side it is searched.
pub trait DoubleEndedSearcher<'a>: ReverseSearcher<'a> {}

/////////////////////////////////////////////////////////////////////////////
// Impl for char
/////////////////////////////////////////////////////////////////////////////

/// Associated type for `<char as Pattern>::Searcher<'a>`.
#[derive(Clone, Debug)]
pub struct CharSearcher<'a> {
    haystack: &'a str,
    // safety invariant: `finger`/`finger_back` must be a valid utf8 byte index of `haystack`
    // This invariant can be broken *within* next_match and next_match_back, however
    // they must exit with fingers on valid code point boundaries.
    /// `finger` is the current byte index of the forward search.
    /// Imagine that it exists before the byte at its index, i.e.
    /// `haystack[finger]` is the first byte of the slice we must inspect during
    /// forward searching
    finger: usize,
    /// `finger_back` is the current byte index of the reverse search.
    /// Imagine that it exists after the byte at its index, i.e.
    /// haystack[finger_back - 1] is the last byte of the slice we must inspect during
    /// forward searching (and thus the first byte to be inspected when calling next_back()).
    finger_back: usize,
    /// The character being searched for
    needle: char,

    // safety invariant: `utf8_size` must be less than 5
    /// The number of bytes `needle` takes up when encoded in utf8.
    utf8_size: u8,
    /// A utf8 encoded copy of the `needle`
    utf8_encoded: [u8; 4],
}

impl CharSearcher<'_> {
    fn utf8_size(&self) -> usize {
        self.utf8_size.into()
    }
}

unsafe impl<'a> Searcher<'a> for CharSearcher<'a> {
    #[inline]
    fn haystack(&self) -> &'a str {
        self.haystack
    }
    #[inline]
    fn next(&mut self) -> SearchStep {
        let old_finger = self.finger;
        // SAFETY: 1-4 guarantee safety of `get_unchecked`
        // 1. `self.finger` and `self.finger_back` are kept on unicode boundaries
        //    (this is invariant)
        // 2. `self.finger >= 0` since it starts at 0 and only increases
        // 3. `self.finger < self.finger_back` because otherwise the char `iter`
        //    would return `SearchStep::Done`
        // 4. `self.finger` comes before the end of the haystack because `self.finger_back`
        //    starts at the end and only decreases
        let slice = unsafe { self.haystack.get_unchecked(old_finger..self.finger_back) };
        let mut iter = slice.chars();
        let old_len = iter.iter.len();
        if let Some(ch) = iter.next() {
            // add byte offset of current character
            // without re-encoding as utf-8
            self.finger += old_len - iter.iter.len();
            if ch == self.needle {
                SearchStep::Match(old_finger, self.finger)
            } else {
                SearchStep::Reject(old_finger, self.finger)
            }
        } else {
            SearchStep::Done
        }
    }
    #[inline]
    fn next_match(&mut self) -> Option<(usize, usize)> {
        loop {
            // get the haystack after the last character found
            let bytes = self.haystack.as_bytes().get(self.finger..self.finger_back)?;
            // the last byte of the utf8 encoded needle
            // SAFETY: we have an invariant that `utf8_size < 5`
            let last_byte = unsafe { *self.utf8_encoded.get_unchecked(self.utf8_size() - 1) };
            if let Some(index) = memchr::memchr(last_byte, bytes) {
                // The new finger is the index of the byte we found,
                // plus one, since we memchr'd for the last byte of the character.
                //
                // Note that this doesn't always give us a finger on a UTF8 boundary.
                // If we *didn't* find our character
                // we may have indexed to the non-last byte of a 3-byte or 4-byte character.
                // We can't just skip to the next valid starting byte because a character like
                // ꁁ (U+A041 YI SYLLABLE PA), utf-8 `EA 81 81` will have us always find
                // the second byte when searching for the third.
                //
                // However, this is totally okay. While we have the invariant that
                // self.finger is on a UTF8 boundary, this invariant is not relied upon
                // within this method (it is relied upon in CharSearcher::next()).
                //
                // We only exit this method when we reach the end of the string, or if we
                // find something. When we find something the `finger` will be set
                // to a UTF8 boundary.
                self.finger += index + 1;
                if self.finger >= self.utf8_size() {
                    let found_char = self.finger - self.utf8_size();
                    if let Some(slice) = self.haystack.as_bytes().get(found_char..self.finger) {
                        if slice == &self.utf8_encoded[0..self.utf8_size()] {
                            return Some((found_char, self.finger));
                        }
                    }
                }
            } else {
                // found nothing, exit
                self.finger = self.finger_back;
                return None;
            }
        }
    }

    // let next_reject use the default implementation from the Searcher trait
}

unsafe impl<'a> ReverseSearcher<'a> for CharSearcher<'a> {
    #[inline]
    fn next_back(&mut self) -> SearchStep {
        let old_finger = self.finger_back;
        // SAFETY: see the comment for next() above
        let slice = unsafe { self.haystack.get_unchecked(self.finger..old_finger) };
        let mut iter = slice.chars();
        let old_len = iter.iter.len();
        if let Some(ch) = iter.next_back() {
            // subtract byte offset of current character
            // without re-encoding as utf-8
            self.finger_back -= old_len - iter.iter.len();
            if ch == self.needle {
                SearchStep::Match(self.finger_back, old_finger)
            } else {
                SearchStep::Reject(self.finger_back, old_finger)
            }
        } else {
            SearchStep::Done
        }
    }
    #[inline]
    fn next_match_back(&mut self) -> Option<(usize, usize)> {
        let haystack = self.haystack.as_bytes();
        loop {
            // get the haystack up to but not including the last character searched
            let bytes = haystack.get(self.finger..self.finger_back)?;
            // the last byte of the utf8 encoded needle
            // SAFETY: we have an invariant that `utf8_size < 5`
            let last_byte = unsafe { *self.utf8_encoded.get_unchecked(self.utf8_size() - 1) };
            if let Some(index) = memchr::memrchr(last_byte, bytes) {
                // we searched a slice that was offset by self.finger,
                // add self.finger to recoup the original index
                let index = self.finger + index;
                // memrchr will return the index of the byte we wish to
                // find. In case of an ASCII character, this is indeed
                // were we wish our new finger to be ("after" the found
                // char in the paradigm of reverse iteration). For
                // multibyte chars we need to skip down by the number of more
                // bytes they have than ASCII
                let shift = self.utf8_size() - 1;
                if index >= shift {
                    let found_char = index - shift;
                    if let Some(slice) = haystack.get(found_char..(found_char + self.utf8_size())) {
                        if slice == &self.utf8_encoded[0..self.utf8_size()] {
                            // move finger to before the character found (i.e., at its start index)
                            self.finger_back = found_char;
                            return Some((self.finger_back, self.finger_back + self.utf8_size()));
                        }
                    }
                }
                // We can't use finger_back = index - size + 1 here. If we found the last char
                // of a different-sized character (or the middle byte of a different character)
                // we need to bump the finger_back down to `index`. This similarly makes
                // `finger_back` have the potential to no longer be on a boundary,
                // but this is OK since we only exit this function on a boundary
                // or when the haystack has been searched completely.
                //
                // Unlike next_match this does not
                // have the problem of repeated bytes in utf-8 because
                // we're searching for the last byte, and we can only have
                // found the last byte when searching in reverse.
                self.finger_back = index;
            } else {
                self.finger_back = self.finger;
                // found nothing, exit
                return None;
            }
        }
    }

    // let next_reject_back use the default implementation from the Searcher trait
}

impl<'a> DoubleEndedSearcher<'a> for CharSearcher<'a> {}

/// Searches for chars that are equal to a given [`char`].
///
/// # Examples
///
/// ```
/// assert_eq!("Hello world".find('o'), Some(4));
/// ```
impl Pattern for char {
    type Searcher<'a> = CharSearcher<'a>;

    #[inline]
    fn into_searcher<'a>(self, haystack: &'a str) -> Self::Searcher<'a> {
        let mut utf8_encoded = [0; char::MAX_LEN_UTF8];
        let utf8_size = self
            .encode_utf8(&mut utf8_encoded)
            .len()
            .try_into()
            .expect("char len should be less than 255");

        CharSearcher {
            haystack,
            finger: 0,
            finger_back: haystack.len(),
            needle: self,
            utf8_size,
            utf8_encoded,
        }
    }

    #[inline]
    fn is_contained_in(self, haystack: &str) -> bool {
        if (self as u32) < 128 {
            haystack.as_bytes().contains(&(self as u8))
        } else {
            let mut buffer = [0u8; 4];
            self.encode_utf8(&mut buffer).is_contained_in(haystack)
        }
    }

    #[inline]
    fn is_prefix_of(self, haystack: &str) -> bool {
        self.encode_utf8(&mut [0u8; 4]).is_prefix_of(haystack)
    }

    #[inline]
    fn strip_prefix_of(self, haystack: &str) -> Option<&str> {
        self.encode_utf8(&mut [0u8; 4]).strip_prefix_of(haystack)
    }

    #[inline]
    fn is_suffix_of<'a>(self, haystack: &'a str) -> bool
    where
        Self::Searcher<'a>: ReverseSearcher<'a>,
    {
        self.encode_utf8(&mut [0u8; 4]).is_suffix_of(haystack)
    }

    #[inline]
    fn strip_suffix_of<'a>(self, haystack: &'a str) -> Option<&'a str>
    where
        Self::Searcher<'a>: ReverseSearcher<'a>,
    {
        self.encode_utf8(&mut [0u8; 4]).strip_suffix_of(haystack)
    }

    #[inline]
    fn as_utf8_pattern(&self) -> Option<Utf8Pattern<'_>> {
        Some(Utf8Pattern::CharPattern(*self))
    }
}

/////////////////////////////////////////////////////////////////////////////
// Impl for a MultiCharEq wrapper
/////////////////////////////////////////////////////////////////////////////

#[doc(hidden)]
trait MultiCharEq {
    fn matches(&mut self, c: char) -> bool;
}

impl<F> MultiCharEq for F
where
    F: FnMut(char) -> bool,
{
    #[inline]
    fn matches(&mut self, c: char) -> bool {
        (*self)(c)
    }
}

impl<const N: usize> MultiCharEq for [char; N] {
    #[inline]
    fn matches(&mut self, c: char) -> bool {
        self.contains(&c)
    }
}

impl<const N: usize> MultiCharEq for &[char; N] {
    #[inline]
    fn matches(&mut self, c: char) -> bool {
        self.contains(&c)
    }
}

impl MultiCharEq for &[char] {
    #[inline]
    fn matches(&mut self, c: char) -> bool {
        self.contains(&c)
    }
}

struct MultiCharEqPattern<C: MultiCharEq>(C);

#[derive(Clone, Debug)]
struct MultiCharEqSearcher<'a, C: MultiCharEq> {
    char_eq: C,
    haystack: &'a str,
    char_indices: super::CharIndices<'a>,
}

impl<C: MultiCharEq> Pattern for MultiCharEqPattern<C> {
    type Searcher<'a> = MultiCharEqSearcher<'a, C>;

    #[inline]
    fn into_searcher(self, haystack: &str) -> MultiCharEqSearcher<'_, C> {
        MultiCharEqSearcher { haystack, char_eq: self.0, char_indices: haystack.char_indices() }
    }
}

unsafe impl<'a, C: MultiCharEq> Searcher<'a> for MultiCharEqSearcher<'a, C> {
    #[inline]
    fn haystack(&self) -> &'a str {
        self.haystack
    }

    #[inline]
    fn next(&mut self) -> SearchStep {
        let s = &mut self.char_indices;
        // Compare lengths of the internal byte slice iterator
        // to find length of current char
        let pre_len = s.iter.iter.len();
        if let Some((i, c)) = s.next() {
            let len = s.iter.iter.len();
            let char_len = pre_len - len;
            if self.char_eq.matches(c) {
                return SearchStep::Match(i, i + char_len);
            } else {
                return SearchStep::Reject(i, i + char_len);
            }
        }
        SearchStep::Done
    }
}

unsafe impl<'a, C: MultiCharEq> ReverseSearcher<'a> for MultiCharEqSearcher<'a, C> {
    #[inline]
    fn next_back(&mut self) -> SearchStep {
        let s = &mut self.char_indices;
        // Compare lengths of the internal byte slice iterator
        // to find length of current char
        let pre_len = s.iter.iter.len();
        if let Some((i, c)) = s.next_back() {
            let len = s.iter.iter.len();
            let char_len = pre_len - len;
            if self.char_eq.matches(c) {
                return SearchStep::Match(i, i + char_len);
            } else {
                return SearchStep::Reject(i, i + char_len);
            }
        }
        SearchStep::Done
    }
}

impl<'a, C: MultiCharEq> DoubleEndedSearcher<'a> for MultiCharEqSearcher<'a, C> {}

/////////////////////////////////////////////////////////////////////////////

macro_rules! pattern_methods {
    ($a:lifetime, $t:ty, $pmap:expr, $smap:expr) => {
        type Searcher<$a> = $t;

        #[inline]
        fn into_searcher<$a>(self, haystack: &$a str) -> $t {
            ($smap)(($pmap)(self).into_searcher(haystack))
        }

        #[inline]
        fn is_contained_in<$a>(self, haystack: &$a str) -> bool {
            ($pmap)(self).is_contained_in(haystack)
        }

        #[inline]
        fn is_prefix_of<$a>(self, haystack: &$a str) -> bool {
            ($pmap)(self).is_prefix_of(haystack)
        }

        #[inline]
        fn strip_prefix_of<$a>(self, haystack: &$a str) -> Option<&$a str> {
            ($pmap)(self).strip_prefix_of(haystack)
        }

        #[inline]
        fn is_suffix_of<$a>(self, haystack: &$a str) -> bool
        where
            $t: ReverseSearcher<$a>,
        {
            ($pmap)(self).is_suffix_of(haystack)
        }

        #[inline]
        fn strip_suffix_of<$a>(self, haystack: &$a str) -> Option<&$a str>
        where
            $t: ReverseSearcher<$a>,
        {
            ($pmap)(self).strip_suffix_of(haystack)
        }
    };
}

macro_rules! searcher_methods {
    (forward) => {
        #[inline]
        fn haystack(&self) -> &'a str {
            self.0.haystack()
        }
        #[inline]
        fn next(&mut self) -> SearchStep {
            self.0.next()
        }
        #[inline]
        fn next_match(&mut self) -> Option<(usize, usize)> {
            self.0.next_match()
        }
        #[inline]
        fn next_reject(&mut self) -> Option<(usize, usize)> {
            self.0.next_reject()
        }
    };
    (reverse) => {
        #[inline]
        fn next_back(&mut self) -> SearchStep {
            self.0.next_back()
        }
        #[inline]
        fn next_match_back(&mut self) -> Option<(usize, usize)> {
            self.0.next_match_back()
        }
        #[inline]
        fn next_reject_back(&mut self) -> Option<(usize, usize)> {
            self.0.next_reject_back()
        }
    };
}

/// Associated type for `<[char; N] as Pattern>::Searcher<'a>`.
#[derive(Clone, Debug)]
pub struct CharArraySearcher<'a, const N: usize>(
    <MultiCharEqPattern<[char; N]> as Pattern>::Searcher<'a>,
);

/// Associated type for `<&[char; N] as Pattern>::Searcher<'a>`.
#[derive(Clone, Debug)]
pub struct CharArrayRefSearcher<'a, 'b, const N: usize>(
    <MultiCharEqPattern<&'b [char; N]> as Pattern>::Searcher<'a>,
);

/// Searches for chars that are equal to any of the [`char`]s in the array.
///
/// # Examples
///
/// ```
/// assert_eq!("Hello world".find(['o', 'l']), Some(2));
/// assert_eq!("Hello world".find(['h', 'w']), Some(6));
/// ```
impl<const N: usize> Pattern for [char; N] {
    pattern_methods!('a, CharArraySearcher<'a, N>, MultiCharEqPattern, CharArraySearcher);
}

unsafe impl<'a, const N: usize> Searcher<'a> for CharArraySearcher<'a, N> {
    searcher_methods!(forward);
}

unsafe impl<'a, const N: usize> ReverseSearcher<'a> for CharArraySearcher<'a, N> {
    searcher_methods!(reverse);
}

impl<'a, const N: usize> DoubleEndedSearcher<'a> for CharArraySearcher<'a, N> {}

/// Searches for chars that are equal to any of the [`char`]s in the array.
///
/// # Examples
///
/// ```
/// assert_eq!("Hello world".find(&['o', 'l']), Some(2));
/// assert_eq!("Hello world".find(&['h', 'w']), Some(6));
/// ```
impl<'b, const N: usize> Pattern for &'b [char; N] {
    pattern_methods!('a, CharArrayRefSearcher<'a, 'b, N>, MultiCharEqPattern, CharArrayRefSearcher);
}

unsafe impl<'a, 'b, const N: usize> Searcher<'a> for CharArrayRefSearcher<'a, 'b, N> {
    searcher_methods!(forward);
}

unsafe impl<'a, 'b, const N: usize> ReverseSearcher<'a> for CharArrayRefSearcher<'a, 'b, N> {
    searcher_methods!(reverse);
}

impl<'a, 'b, const N: usize> DoubleEndedSearcher<'a> for CharArrayRefSearcher<'a, 'b, N> {}

/////////////////////////////////////////////////////////////////////////////
// Impl for &[char]
/////////////////////////////////////////////////////////////////////////////

// Todo: Change / Remove due to ambiguity in meaning.

/// Associated type for `<&[char] as Pattern>::Searcher<'a>`.
#[derive(Clone, Debug)]
pub struct CharSliceSearcher<'a, 'b>(<MultiCharEqPattern<&'b [char]> as Pattern>::Searcher<'a>);

unsafe impl<'a, 'b> Searcher<'a> for CharSliceSearcher<'a, 'b> {
    searcher_methods!(forward);
}

unsafe impl<'a, 'b> ReverseSearcher<'a> for CharSliceSearcher<'a, 'b> {
    searcher_methods!(reverse);
}

impl<'a, 'b> DoubleEndedSearcher<'a> for CharSliceSearcher<'a, 'b> {}

/// Searches for chars that are equal to any of the [`char`]s in the slice.
///
/// # Examples
///
/// ```
/// assert_eq!("Hello world".find(&['o', 'l'][..]), Some(2));
/// assert_eq!("Hello world".find(&['h', 'w'][..]), Some(6));
/// ```
impl<'b> Pattern for &'b [char] {
    pattern_methods!('a, CharSliceSearcher<'a, 'b>, MultiCharEqPattern, CharSliceSearcher);
}

/////////////////////////////////////////////////////////////////////////////
// Impl for F: FnMut(char) -> bool
/////////////////////////////////////////////////////////////////////////////

/// Associated type for `<F as Pattern>::Searcher<'a>`.
#[derive(Clone)]
pub struct CharPredicateSearcher<'a, F>(<MultiCharEqPattern<F> as Pattern>::Searcher<'a>)
where
    F: FnMut(char) -> bool;

impl<F> fmt::Debug for CharPredicateSearcher<'_, F>
where
    F: FnMut(char) -> bool,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CharPredicateSearcher")
            .field("haystack", &self.0.haystack)
            .field("char_indices", &self.0.char_indices)
            .finish()
    }
}
unsafe impl<'a, F> Searcher<'a> for CharPredicateSearcher<'a, F>
where
    F: FnMut(char) -> bool,
{
    searcher_methods!(forward);
}

unsafe impl<'a, F> ReverseSearcher<'a> for CharPredicateSearcher<'a, F>
where
    F: FnMut(char) -> bool,
{
    searcher_methods!(reverse);
}

impl<'a, F> DoubleEndedSearcher<'a> for CharPredicateSearcher<'a, F> where F: FnMut(char) -> bool {}

/// Searches for [`char`]s that match the given predicate.
///
/// # Examples
///
/// ```
/// assert_eq!("Hello world".find(char::is_uppercase), Some(0));
/// assert_eq!("Hello world".find(|c| "aeiou".contains(c)), Some(1));
/// ```
impl<F> Pattern for F
where
    F: FnMut(char) -> bool,
{
    pattern_methods!('a, CharPredicateSearcher<'a, F>, MultiCharEqPattern, CharPredicateSearcher);
}

/////////////////////////////////////////////////////////////////////////////
// Impl for &&str
/////////////////////////////////////////////////////////////////////////////

/// Delegates to the `&str` impl.
impl<'b, 'c> Pattern for &'c &'b str {
    pattern_methods!('a, StrSearcher<'a, 'b>, |&s| s, |s| s);
}

/////////////////////////////////////////////////////////////////////////////
// Impl for &str
/////////////////////////////////////////////////////////////////////////////

/// Non-allocating substring search.
///
/// Will handle the pattern `""` as returning empty matches at each character
/// boundary.
///
/// # Examples
///
/// ```
/// assert_eq!("Hello world".find("world"), Some(6));
/// ```
impl<'b> Pattern for &'b str {
    type Searcher<'a> = StrSearcher<'a, 'b>;

    #[inline]
    fn into_searcher(self, haystack: &str) -> StrSearcher<'_, 'b> {
        StrSearcher::new(haystack, self)
    }

    /// Checks whether the pattern matches at the front of the haystack.
    #[inline]
    fn is_prefix_of(self, haystack: &str) -> bool {
        haystack.as_bytes().starts_with(self.as_bytes())
    }

    /// Checks whether the pattern matches anywhere in the haystack
    #[inline]
    fn is_contained_in(self, haystack: &str) -> bool {
        if self.len() == 0 {
            return true;
        }

        match self.len().cmp(&haystack.len()) {
            Ordering::Less => {
                if self.len() == 1 {
                    return haystack.as_bytes().contains(&self.as_bytes()[0]);
                }

                #[cfg(any(
                    all(target_arch = "x86_64", target_feature = "sse2"),
                    all(target_arch = "loongarch64", target_feature = "lsx")
                ))]
                if self.len() <= 32 {
                    if let Some(result) = simd_contains(self, haystack) {
                        return result;
                    }
                }

                self.into_searcher(haystack).next_match().is_some()
            }
            _ => self == haystack,
        }
    }

    /// Removes the pattern from the front of haystack, if it matches.
    #[inline]
    fn strip_prefix_of(self, haystack: &str) -> Option<&str> {
        if self.is_prefix_of(haystack) {
            // SAFETY: prefix was just verified to exist.
            unsafe { Some(haystack.get_unchecked(self.as_bytes().len()..)) }
        } else {
            None
        }
    }

    /// Checks whether the pattern matches at the back of the haystack.
    #[inline]
    fn is_suffix_of<'a>(self, haystack: &'a str) -> bool
    where
        Self::Searcher<'a>: ReverseSearcher<'a>,
    {
        haystack.as_bytes().ends_with(self.as_bytes())
    }

    /// Removes the pattern from the back of haystack, if it matches.
    #[inline]
    fn strip_suffix_of<'a>(self, haystack: &'a str) -> Option<&'a str>
    where
        Self::Searcher<'a>: ReverseSearcher<'a>,
    {
        if self.is_suffix_of(haystack) {
            let i = haystack.len() - self.as_bytes().len();
            // SAFETY: suffix was just verified to exist.
            unsafe { Some(haystack.get_unchecked(..i)) }
        } else {
            None
        }
    }

    #[inline]
    fn as_utf8_pattern(&self) -> Option<Utf8Pattern<'_>> {
        Some(Utf8Pattern::StringPattern(self.as_bytes()))
    }
}

/////////////////////////////////////////////////////////////////////////////
// Two Way substring searcher
/////////////////////////////////////////////////////////////////////////////

#[derive(Clone, Debug)]
/// Associated type for `<&str as Pattern>::Searcher<'a>`.
pub struct StrSearcher<'a, 'b> {
    haystack: &'a str,
    needle: &'b str,

    searcher: StrSearcherImpl,
}

#[derive(Clone, Debug)]
enum StrSearcherImpl {
    Empty(EmptyNeedle),
    TwoWay(TwoWaySearcher),
}

#[derive(Clone, Debug)]
struct EmptyNeedle {
    position: usize,
    end: usize,
    is_match_fw: bool,
    is_match_bw: bool,
    // Needed in case of an empty haystack, see #85462
    is_finished: bool,
}

impl<'a, 'b> StrSearcher<'a, 'b> {
    fn new(haystack: &'a str, needle: &'b str) -> StrSearcher<'a, 'b> {
        if needle.is_empty() {
            StrSearcher {
                haystack,
                needle,
                searcher: StrSearcherImpl::Empty(EmptyNeedle {
                    position: 0,
                    end: haystack.len(),
                    is_match_fw: true,
                    is_match_bw: true,
                    is_finished: false,
                }),
            }
        } else {
            StrSearcher {
                haystack,
                needle,
                searcher: StrSearcherImpl::TwoWay(TwoWaySearcher::new(
                    needle.as_bytes(),
                    haystack.len(),
                )),
            }
        }
    }
}

unsafe impl<'a, 'b> Searcher<'a> for StrSearcher<'a, 'b> {
    #[inline]
    fn haystack(&self) -> &'a str {
        self.haystack
    }

    #[inline]
    fn next(&mut self) -> SearchStep {
        match self.searcher {
            StrSearcherImpl::Empty(ref mut searcher) => {
                if searcher.is_finished {
                    return SearchStep::Done;
                }
                // empty needle rejects every char and matches every empty string between them
                let is_match = searcher.is_match_fw;
                searcher.is_match_fw = !searcher.is_match_fw;
                let pos = searcher.position;
                match self.haystack[pos..].chars().next() {
                    _ if is_match => SearchStep::Match(pos, pos),
                    None => {
                        searcher.is_finished = true;
                        SearchStep::Done
                    }
                    Some(ch) => {
                        searcher.position += ch.len_utf8();
                        SearchStep::Reject(pos, searcher.position)
                    }
                }
            }
            StrSearcherImpl::TwoWay(ref mut searcher) => {
                // TwoWaySearcher produces valid *Match* indices that split at char boundaries
                // as long as it does correct matching and that haystack and needle are
                // valid UTF-8
                // *Rejects* from the algorithm can fall on any indices, but we will walk them
                // manually to the next character boundary, so that they are utf-8 safe.
                if searcher.position == self.haystack.len() {
                    return SearchStep::Done;
                }
                let is_long = searcher.memory == usize::MAX;
                match searcher.next::<RejectAndMatch>(
                    self.haystack.as_bytes(),
                    self.needle.as_bytes(),
                    is_long,
                ) {
                    SearchStep::Reject(a, mut b) => {
                        // skip to next char boundary
                        while !self.haystack.is_char_boundary(b) {
                            b += 1;
                        }
                        searcher.position = cmp::max(b, searcher.position);
                        SearchStep::Reject(a, b)
                    }
                    otherwise => otherwise,
                }
            }
        }
    }

    #[inline]
    fn next_match(&mut self) -> Option<(usize, usize)> {
        match self.searcher {
            StrSearcherImpl::Empty(..) => loop {
                match self.next() {
                    SearchStep::Match(a, b) => return Some((a, b)),
                    SearchStep::Done => return None,
                    SearchStep::Reject(..) => {}
                }
            },
            StrSearcherImpl::TwoWay(ref mut searcher) => {
                let is_long = searcher.memory == usize::MAX;
                // write out `true` and `false` cases to encourage the compiler
                // to specialize the two cases separately.
                if is_long {
                    searcher.next::<MatchOnly>(
                        self.haystack.as_bytes(),
                        self.needle.as_bytes(),
                        true,
                    )
                } else {
                    searcher.next::<MatchOnly>(
                        self.haystack.as_bytes(),
                        self.needle.as_bytes(),
                        false,
                    )
                }
            }
        }
    }
}

unsafe impl<'a, 'b> ReverseSearcher<'a> for StrSearcher<'a, 'b> {
    #[inline]
    fn next_back(&mut self) -> SearchStep {
        match self.searcher {
            StrSearcherImpl::Empty(ref mut searcher) => {
                if searcher.is_finished {
                    return SearchStep::Done;
                }
                let is_match = searcher.is_match_bw;
                searcher.is_match_bw = !searcher.is_match_bw;
                let end = searcher.end;
                match self.haystack[..end].chars().next_back() {
                    _ if is_match => SearchStep::Match(end, end),
                    None => {
                        searcher.is_finished = true;
                        SearchStep::Done
                    }
                    Some(ch) => {
                        searcher.end -= ch.len_utf8();
                        SearchStep::Reject(searcher.end, end)
                    }
                }
            }
            StrSearcherImpl::TwoWay(ref mut searcher) => {
                if searcher.end == 0 {
                    return SearchStep::Done;
                }
                let is_long = searcher.memory == usize::MAX;
                match searcher.next_back::<RejectAndMatch>(
                    self.haystack.as_bytes(),
                    self.needle.as_bytes(),
                    is_long,
                ) {
                    SearchStep::Reject(mut a, b) => {
                        // skip to next char boundary
                        while !self.haystack.is_char_boundary(a) {
                            a -= 1;
                        }
                        searcher.end = cmp::min(a, searcher.end);
                        SearchStep::Reject(a, b)
                    }
                    otherwise => otherwise,
                }
            }
        }
    }

    #[inline]
    fn next_match_back(&mut self) -> Option<(usize, usize)> {
        match self.searcher {
            StrSearcherImpl::Empty(..) => loop {
                match self.next_back() {
                    SearchStep::Match(a, b) => return Some((a, b)),
                    SearchStep::Done => return None,
                    SearchStep::Reject(..) => {}
                }
            },
            StrSearcherImpl::TwoWay(ref mut searcher) => {
                let is_long = searcher.memory == usize::MAX;
                // write out `true` and `false`, like `next_match`
                if is_long {
                    searcher.next_back::<MatchOnly>(
                        self.haystack.as_bytes(),
                        self.needle.as_bytes(),
                        true,
                    )
                } else {
                    searcher.next_back::<MatchOnly>(
                        self.haystack.as_bytes(),
                        self.needle.as_bytes(),
                        false,
                    )
                }
            }
        }
    }
}

/// The internal state of the two-way substring search algorithm.
#[derive(Clone, Debug)]
struct TwoWaySearcher {
    // constants
    /// critical factorization index
    crit_pos: usize,
    /// critical factorization index for reversed needle
    crit_pos_back: usize,
    period: usize,
    /// `byteset` is an extension (not part of the two way algorithm);
    /// it's a 64-bit "fingerprint" where each set bit `j` corresponds
    /// to a (byte & 63) == j present in the needle.
    byteset: u64,

    // variables
    position: usize,
    end: usize,
    /// index into needle before which we have already matched
    memory: usize,
    /// index into needle after which we have already matched
    memory_back: usize,
}

/*
    This is the Two-Way search algorithm, which was introduced in the paper:
    Crochemore, M., Perrin, D., 1991, Two-way string-matching, Journal of the ACM 38(3):651-675.

    Here's some background information.

    A *word* is a string of symbols. The *length* of a word should be a familiar
    notion, and here we denote it for any word x by |x|.
    (We also allow for the possibility of the *empty word*, a word of length zero).

    If x is any non-empty word, then an integer p with 0 < p <= |x| is said to be a
    *period* for x iff for all i with 0 <= i <= |x| - p - 1, we have x[i] == x[i+p].
    For example, both 1 and 2 are periods for the string "aa". As another example,
    the only period of the string "abcd" is 4.

    We denote by period(x) the *smallest* period of x (provided that x is non-empty).
    This is always well-defined since every non-empty word x has at least one period,
    |x|. We sometimes call this *the period* of x.

    If u, v and x are words such that x = uv, where uv is the concatenation of u and
    v, then we say that (u, v) is a *factorization* of x.

    Let (u, v) be a factorization for a word x. Then if w is a non-empty word such
    that both of the following hold

      - either w is a suffix of u or u is a suffix of w
      - either w is a prefix of v or v is a prefix of w

    then w is said to be a *repetition* for the factorization (u, v).

    Just to unpack this, there are four possibilities here. Let w = "abc". Then we
    might have:

      - w is a suffix of u and w is a prefix of v. ex: ("lolabc", "abcde")
      - w is a suffix of u and v is a prefix of w. ex: ("lolabc", "ab")
      - u is a suffix of w and w is a prefix of v. ex: ("bc", "abchi")
      - u is a suffix of w and v is a prefix of w. ex: ("bc", "a")

    Note that the word vu is a repetition for any factorization (u,v) of x = uv,
    so every factorization has at least one repetition.

    If x is a string and (u, v) is a factorization for x, then a *local period* for
    (u, v) is an integer r such that there is some word w such that |w| = r and w is
    a repetition for (u, v).

    We denote by local_period(u, v) the smallest local period of (u, v). We sometimes
    call this *the local period* of (u, v). Provided that x = uv is non-empty, this
    is well-defined (because each non-empty word has at least one factorization, as
    noted above).

    It can be proven that the following is an equivalent definition of a local period
    for a factorization (u, v): any positive integer r such that x[i] == x[i+r] for
    all i such that |u| - r <= i <= |u| - 1 and such that both x[i] and x[i+r] are
    defined. (i.e., i > 0 and i + r < |x|).

    Using the above reformulation, it is easy to prove that

        1 <= local_period(u, v) <= period(uv)

    A factorization (u, v) of x such that local_period(u,v) = period(x) is called a
    *critical factorization*.

    The algorithm hinges on the following theorem, which is stated without proof:

    **Critical Factorization Theorem** Any word x has at least one critical
    factorization (u, v) such that |u| < period(x).

    The purpose of maximal_suffix is to find such a critical factorization.

    If the period is short, compute another factorization x = u' v' to use
    for reverse search, chosen instead so that |v'| < period(x).

*/
impl TwoWaySearcher {
    fn new(needle: &[u8], end: usize) -> TwoWaySearcher {
        let (crit_pos_false, period_false) = TwoWaySearcher::maximal_suffix(needle, false);
        let (crit_pos_true, period_true) = TwoWaySearcher::maximal_suffix(needle, true);

        let (crit_pos, period) = if crit_pos_false > crit_pos_true {
            (crit_pos_false, period_false)
        } else {
            (crit_pos_true, period_true)
        };

        // A particularly readable explanation of what's going on here can be found
        // in Crochemore and Rytter's book "Text Algorithms", ch 13. Specifically
        // see the code for "Algorithm CP" on p. 323.
        //
        // What's going on is we have some critical factorization (u, v) of the
        // needle, and we want to determine whether u is a suffix of
        // &v[..period]. If it is, we use "Algorithm CP1". Otherwise we use
        // "Algorithm CP2", which is optimized for when the period of the needle
        // is large.
        if needle[..crit_pos] == needle[period..period + crit_pos] {
            // short period case -- the period is exact
            // compute a separate critical factorization for the reversed needle
            // x = u' v' where |v'| < period(x).
            //
            // This is sped up by the period being known already.
            // Note that a case like x = "acba" may be factored exactly forwards
            // (crit_pos = 1, period = 3) while being factored with approximate
            // period in reverse (crit_pos = 2, period = 2). We use the given
            // reverse factorization but keep the exact period.
            let crit_pos_back = needle.len()
                - cmp::max(
                    TwoWaySearcher::reverse_maximal_suffix(needle, period, false),
                    TwoWaySearcher::reverse_maximal_suffix(needle, period, true),
                );

            TwoWaySearcher {
                crit_pos,
                crit_pos_back,
                period,
                byteset: Self::byteset_create(&needle[..period]),

                position: 0,
                end,
                memory: 0,
                memory_back: needle.len(),
            }
        } else {
            // long period case -- we have an approximation to the actual period,
            // and don't use memorization.
            //
            // Approximate the period by lower bound max(|u|, |v|) + 1.
            // The critical factorization is efficient to use for both forward and
            // reverse search.

            TwoWaySearcher {
                crit_pos,
                crit_pos_back: crit_pos,
                period: cmp::max(crit_pos, needle.len() - crit_pos) + 1,
                byteset: Self::byteset_create(needle),

                position: 0,
                end,
                memory: usize::MAX, // Dummy value to signify that the period is long
                memory_back: usize::MAX,
            }
        }
    }

    #[inline]
    fn byteset_create(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0, |a, &b| (1 << (b & 0x3f)) | a)
    }

    #[inline]
    fn byteset_contains(&self, byte: u8) -> bool {
        (self.byteset >> ((byte & 0x3f) as usize)) & 1 != 0
    }

    // One of the main ideas of Two-Way is that we factorize the needle into
    // two halves, (u, v), and begin trying to find v in the haystack by scanning
    // left to right. If v matches, we try to match u by scanning right to left.
    // How far we can jump when we encounter a mismatch is all based on the fact
    // that (u, v) is a critical factorization for the needle.
    #[inline]
    fn next<S>(&mut self, haystack: &[u8], needle: &[u8], long_period: bool) -> S::Output
    where
        S: TwoWayStrategy,
    {
        // `next()` uses `self.position` as its cursor
        let old_pos = self.position;
        let needle_last = needle.len() - 1;
        'search: loop {
            // Check that we have room to search in
            // position + needle_last can not overflow if we assume slices
            // are bounded by isize's range.
            let tail_byte = match haystack.get(self.position + needle_last) {
                Some(&b) => b,
                None => {
                    self.position = haystack.len();
                    return S::rejecting(old_pos, self.position);
                }
            };

            if S::use_early_reject() && old_pos != self.position {
                return S::rejecting(old_pos, self.position);
            }

            // Quickly skip by large portions unrelated to our substring
            if !self.byteset_contains(tail_byte) {
                self.position += needle.len();
                if !long_period {
                    self.memory = 0;
                }
                continue 'search;
            }

            // See if the right part of the needle matches
            let start =
                if long_period { self.crit_pos } else { cmp::max(self.crit_pos, self.memory) };
            for i in start..needle.len() {
                if needle[i] != haystack[self.position + i] {
                    self.position += i - self.crit_pos + 1;
                    if !long_period {
                        self.memory = 0;
                    }
                    continue 'search;
                }
            }

            // See if the left part of the needle matches
            let start = if long_period { 0 } else { self.memory };
            for i in (start..self.crit_pos).rev() {
                if needle[i] != haystack[self.position + i] {
                    self.position += self.period;
                    if !long_period {
                        self.memory = needle.len() - self.period;
                    }
                    continue 'search;
                }
            }

            // We have found a match!
            let match_pos = self.position;

            // Note: add self.period instead of needle.len() to have overlapping matches
            self.position += needle.len();
            if !long_period {
                self.memory = 0; // set to needle.len() - self.period for overlapping matches
            }

            return S::matching(match_pos, match_pos + needle.len());
        }
    }

    // Follows the ideas in `next()`.
    //
    // The definitions are symmetrical, with period(x) = period(reverse(x))
    // and local_period(u, v) = local_period(reverse(v), reverse(u)), so if (u, v)
    // is a critical factorization, so is (reverse(v), reverse(u)).
    //
    // For the reverse case we have computed a critical factorization x = u' v'
    // (field `crit_pos_back`). We need |u| < period(x) for the forward case and
    // thus |v'| < period(x) for the reverse.
    //
    // To search in reverse through the haystack, we search forward through
    // a reversed haystack with a reversed needle, matching first u' and then v'.
    #[inline]
    fn next_back<S>(&mut self, haystack: &[u8], needle: &[u8], long_period: bool) -> S::Output
    where
        S: TwoWayStrategy,
    {
        // `next_back()` uses `self.end` as its cursor -- so that `next()` and `next_back()`
        // are independent.
        let old_end = self.end;
        'search: loop {
            // Check that we have room to search in
            // end - needle.len() will wrap around when there is no more room,
            // but due to slice length limits it can never wrap all the way back
            // into the length of haystack.
            let front_byte = match haystack.get(self.end.wrapping_sub(needle.len())) {
                Some(&b) => b,
                None => {
                    self.end = 0;
                    return S::rejecting(0, old_end);
                }
            };

            if S::use_early_reject() && old_end != self.end {
                return S::rejecting(self.end, old_end);
            }

            // Quickly skip by large portions unrelated to our substring
            if !self.byteset_contains(front_byte) {
                self.end -= needle.len();
                if !long_period {
                    self.memory_back = needle.len();
                }
                continue 'search;
            }

            // See if the left part of the needle matches
            let crit = if long_period {
                self.crit_pos_back
            } else {
                cmp::min(self.crit_pos_back, self.memory_back)
            };
            for i in (0..crit).rev() {
                if needle[i] != haystack[self.end - needle.len() + i] {
                    self.end -= self.crit_pos_back - i;
                    if !long_period {
                        self.memory_back = needle.len();
                    }
                    continue 'search;
                }
            }

            // See if the right part of the needle matches
            let needle_end = if long_period { needle.len() } else { self.memory_back };
            for i in self.crit_pos_back..needle_end {
                if needle[i] != haystack[self.end - needle.len() + i] {
                    self.end -= self.period;
                    if !long_period {
                        self.memory_back = self.period;
                    }
                    continue 'search;
                }
            }

            // We have found a match!
            let match_pos = self.end - needle.len();
            // Note: sub self.period instead of needle.len() to have overlapping matches
            self.end -= needle.len();
            if !long_period {
                self.memory_back = needle.len();
            }

            return S::matching(match_pos, match_pos + needle.len());
        }
    }

    // Compute the maximal suffix of `arr`.
    //
    // The maximal suffix is a possible critical factorization (u, v) of `arr`.
    //
    // Returns (`i`, `p`) where `i` is the starting index of v and `p` is the
    // period of v.
    //
    // `order_greater` determines if lexical order is `<` or `>`. Both
    // orders must be computed -- the ordering with the largest `i` gives
    // a critical factorization.
    //
    // For long period cases, the resulting period is not exact (it is too short).
    #[inline]
    fn maximal_suffix(arr: &[u8], order_greater: bool) -> (usize, usize) {
        let mut left = 0; // Corresponds to i in the paper
        let mut right = 1; // Corresponds to j in the paper
        let mut offset = 0; // Corresponds to k in the paper, but starting at 0
        // to match 0-based indexing.
        let mut period = 1; // Corresponds to p in the paper

        while let Some(&a) = arr.get(right + offset) {
            // `left` will be inbounds when `right` is.
            let b = arr[left + offset];
            if (a < b && !order_greater) || (a > b && order_greater) {
                // Suffix is smaller, period is entire prefix so far.
                right += offset + 1;
                offset = 0;
                period = right - left;
            } else if a == b {
                // Advance through repetition of the current period.
                if offset + 1 == period {
                    right += offset + 1;
                    offset = 0;
                } else {
                    offset += 1;
                }
            } else {
                // Suffix is larger, start over from current location.
                left = right;
                right += 1;
                offset = 0;
                period = 1;
            }
        }
        (left, period)
    }

    // Compute the maximal suffix of the reverse of `arr`.
    //
    // The maximal suffix is a possible critical factorization (u', v') of `arr`.
    //
    // Returns `i` where `i` is the starting index of v', from the back;
    // returns immediately when a period of `known_period` is reached.
    //
    // `order_greater` determines if lexical order is `<` or `>`. Both
    // orders must be computed -- the ordering with the largest `i` gives
    // a critical factorization.
    //
    // For long period cases, the resulting period is not exact (it is too short).
    fn reverse_maximal_suffix(arr: &[u8], known_period: usize, order_greater: bool) -> usize {
        let mut left = 0; // Corresponds to i in the paper
        let mut right = 1; // Corresponds to j in the paper
        let mut offset = 0; // Corresponds to k in the paper, but starting at 0
        // to match 0-based indexing.
        let mut period = 1; // Corresponds to p in the paper
        let n = arr.len();

        while right + offset < n {
            let a = arr[n - (1 + right + offset)];
            let b = arr[n - (1 + left + offset)];
            if (a < b && !order_greater) || (a > b && order_greater) {
                // Suffix is smaller, period is entire prefix so far.
                right += offset + 1;
                offset = 0;
                period = right - left;
            } else if a == b {
                // Advance through repetition of the current period.
                if offset + 1 == period {
                    right += offset + 1;
                    offset = 0;
                } else {
                    offset += 1;
                }
            } else {
                // Suffix is larger, start over from current location.
                left = right;
                right += 1;
                offset = 0;
                period = 1;
            }
            if period == known_period {
                break;
            }
        }
        debug_assert!(period <= known_period);
        left
    }
}

// TwoWayStrategy allows the algorithm to either skip non-matches as quickly
// as possible, or to work in a mode where it emits Rejects relatively quickly.
trait TwoWayStrategy {
    type Output;
    fn use_early_reject() -> bool;
    fn rejecting(a: usize, b: usize) -> Self::Output;
    fn matching(a: usize, b: usize) -> Self::Output;
}

/// Skip to match intervals as quickly as possible
enum MatchOnly {}

impl TwoWayStrategy for MatchOnly {
    type Output = Option<(usize, usize)>;

    #[inline]
    fn use_early_reject() -> bool {
        false
    }
    #[inline]
    fn rejecting(_a: usize, _b: usize) -> Self::Output {
        None
    }
    #[inline]
    fn matching(a: usize, b: usize) -> Self::Output {
        Some((a, b))
    }
}

/// Emit Rejects regularly
enum RejectAndMatch {}

impl TwoWayStrategy for RejectAndMatch {
    type Output = SearchStep;

    #[inline]
    fn use_early_reject() -> bool {
        true
    }
    #[inline]
    fn rejecting(a: usize, b: usize) -> Self::Output {
        SearchStep::Reject(a, b)
    }
    #[inline]
    fn matching(a: usize, b: usize) -> Self::Output {
        SearchStep::Match(a, b)
    }
}

/// SIMD search for short needles based on
/// Wojciech Muła's "SIMD-friendly algorithms for substring searching"[0]
///
/// It skips ahead by the vector width on each iteration (rather than the needle length as two-way
/// does) by probing the first and last byte of the needle for the whole vector width
/// and only doing full needle comparisons when the vectorized probe indicated potential matches.
///
/// Since the x86_64 baseline only offers SSE2 we only use u8x16 here.
/// If we ever ship std with for x86-64-v3 or adapt this for other platforms then wider vectors
/// should be evaluated.
///
/// Similarly, on LoongArch the 128-bit LSX vector extension is the baseline,
/// so we also use `u8x16` there. Wider vector widths may be considered
/// for future LoongArch extensions (e.g., LASX).
///
/// For haystacks smaller than vector-size + needle length it falls back to
/// a naive O(n*m) search so this implementation should not be called on larger needles.
///
/// [0]: http://0x80.pl/articles/simd-strfind.html#sse-avx2
#[cfg(any(
    all(target_arch = "x86_64", target_feature = "sse2"),
    all(target_arch = "loongarch64", target_feature = "lsx")
))]
#[inline]
fn simd_contains(needle: &str, haystack: &str) -> Option<bool> {
    let needle = needle.as_bytes();
    let haystack = haystack.as_bytes();

    debug_assert!(needle.len() > 1);

    use crate::ops::BitAnd;
    use crate::simd::cmp::SimdPartialEq;
    use crate::simd::{mask8x16 as Mask, u8x16 as Block};

    let first_probe = needle[0];
    let last_byte_offset = needle.len() - 1;

    // the offset used for the 2nd vector
    let second_probe_offset = if needle.len() == 2 {
        // never bail out on len=2 needles because the probes will fully cover them and have
        // no degenerate cases.
        1
    } else {
        // try a few bytes in case first and last byte of the needle are the same
        let Some(second_probe_offset) =
            (needle.len().saturating_sub(4)..needle.len()).rfind(|&idx| needle[idx] != first_probe)
        else {
            // fall back to other search methods if we can't find any different bytes
            // since we could otherwise hit some degenerate cases
            return None;
        };
        second_probe_offset
    };

    // do a naive search if the haystack is too small to fit
    if haystack.len() < Block::LEN + last_byte_offset {
        return Some(haystack.windows(needle.len()).any(|c| c == needle));
    }

    let first_probe: Block = Block::splat(first_probe);
    let second_probe: Block = Block::splat(needle[second_probe_offset]);
    // first byte are already checked by the outer loop. to verify a match only the
    // remainder has to be compared.
    let trimmed_needle = &needle[1..];

    // this #[cold] is load-bearing, benchmark before removing it...
    let check_mask = #[cold]
    |idx, mask: u16, skip: bool| -> bool {
        if skip {
            return false;
        }

        // and so is this. optimizations are weird.
        let mut mask = mask;

        while mask != 0 {
            let trailing = mask.trailing_zeros();
            let offset = idx + trailing as usize + 1;
            // SAFETY: mask is between 0 and 15 trailing zeroes, we skip one additional byte that was already compared
            // and then take trimmed_needle.len() bytes. This is within the bounds defined by the outer loop
            unsafe {
                let sub = haystack.get_unchecked(offset..).get_unchecked(..trimmed_needle.len());
                if small_slice_eq(sub, trimmed_needle) {
                    return true;
                }
            }
            mask &= !(1 << trailing);
        }
        false
    };

    let test_chunk = |idx| -> u16 {
        // SAFETY: this requires at least LANES bytes being readable at idx
        // that is ensured by the loop ranges (see comments below)
        let a: Block = unsafe { haystack.as_ptr().add(idx).cast::<Block>().read_unaligned() };
        // SAFETY: this requires LANES + block_offset bytes being readable at idx
        let b: Block = unsafe {
            haystack.as_ptr().add(idx).add(second_probe_offset).cast::<Block>().read_unaligned()
        };
        let eq_first: Mask = a.simd_eq(first_probe);
        let eq_last: Mask = b.simd_eq(second_probe);
        let both = eq_first.bitand(eq_last);
        let mask = both.to_bitmask() as u16;

        mask
    };

    let mut i = 0;
    let mut result = false;
    // The loop condition must ensure that there's enough headroom to read LANE bytes,
    // and not only at the current index but also at the index shifted by block_offset
    const UNROLL: usize = 4;
    while i + last_byte_offset + UNROLL * Block::LEN < haystack.len() && !result {
        let mut masks = [0u16; UNROLL];
        for j in 0..UNROLL {
            masks[j] = test_chunk(i + j * Block::LEN);
        }
        for j in 0..UNROLL {
            let mask = masks[j];
            if mask != 0 {
                result |= check_mask(i + j * Block::LEN, mask, result);
            }
        }
        i += UNROLL * Block::LEN;
    }
    while i + last_byte_offset + Block::LEN < haystack.len() && !result {
        let mask = test_chunk(i);
        if mask != 0 {
            result |= check_mask(i, mask, result);
        }
        i += Block::LEN;
    }

    // Process the tail that didn't fit into LANES-sized steps.
    // This simply repeats the same procedure but as right-aligned chunk instead
    // of a left-aligned one. The last byte must be exactly flush with the string end so
    // we don't miss a single byte or read out of bounds.
    let i = haystack.len() - last_byte_offset - Block::LEN;
    let mask = test_chunk(i);
    if mask != 0 {
        result |= check_mask(i, mask, result);
    }

    Some(result)
}

/// Compares short slices for equality.
///
/// It avoids a call to libc's memcmp which is faster on long slices
/// due to SIMD optimizations but it incurs a function call overhead.
///
/// # Safety
///
/// Both slices must have the same length.
#[cfg(any(
    all(target_arch = "x86_64", any(kani, target_feature = "sse2")),
    all(target_arch = "loongarch64", target_feature = "lsx")
))]
#[inline]
#[requires(x.len() == y.len())]
unsafe fn small_slice_eq(x: &[u8], y: &[u8]) -> bool {
    debug_assert_eq!(x.len(), y.len());
    // This function is adapted from
    // https://github.com/BurntSushi/memchr/blob/8037d11b4357b0f07be2bb66dc2659d9cf28ad32/src/memmem/util.rs#L32

    // If we don't have enough bytes to do 4-byte at a time loads, then
    // fall back to the naive slow version.
    //
    // Potential alternative: We could do a copy_nonoverlapping combined with a mask instead
    // of a loop. Benchmark it.
    if x.len() < 4 {
        for (&b1, &b2) in x.iter().zip(y) {
            if b1 != b2 {
                return false;
            }
        }
        return true;
    }
    // When we have 4 or more bytes to compare, then proceed in chunks of 4 at
    // a time using unaligned loads.
    //
    // Also, why do 4 byte loads instead of, say, 8 byte loads? The reason is
    // that this particular version of memcmp is likely to be called with tiny
    // needles. That means that if we do 8 byte loads, then a higher proportion
    // of memcmp calls will use the slower variant above. With that said, this
    // is a hypothesis and is only loosely supported by benchmarks. There's
    // likely some improvement that could be made here. The main thing here
    // though is to optimize for latency, not throughput.

    // SAFETY: Via the conditional above, we know that both `px` and `py`
    // have the same length, so `px < pxend` implies that `py < pyend`.
    // Thus, dereferencing both `px` and `py` in the loop below is safe.
    //
    // Moreover, we set `pxend` and `pyend` to be 4 bytes before the actual
    // end of `px` and `py`. Thus, the final dereference outside of the
    // loop is guaranteed to be valid. (The final comparison will overlap with
    // the last comparison done in the loop for lengths that aren't multiples
    // of four.)
    //
    // Finally, we needn't worry about alignment here, since we do unaligned
    // loads.
    unsafe {
        let (mut px, mut py) = (x.as_ptr(), y.as_ptr());
        let (pxend, pyend) = (px.add(x.len() - 4), py.add(y.len() - 4));
        #[loop_invariant(crate::ub_checks::same_allocation(on_entry(px), px)
        && crate::ub_checks::same_allocation(on_entry(py), py)
        && px.addr() >= on_entry(px).addr()
        && py.addr() >= on_entry(py).addr()
        && px.addr() - on_entry(px).addr() == py.addr() - on_entry(py).addr())]
        while px < pxend {
            let vx = (px as *const u32).read_unaligned();
            let vy = (py as *const u32).read_unaligned();
            if vx != vy {
                return false;
            }
            px = px.add(4);
            py = py.add(4);
        }
        let vx = (pxend as *const u32).read_unaligned();
        let vy = (pyend as *const u32).read_unaligned();
        vx == vy
    }
}

#[cfg(kani)]
#[unstable(feature = "kani", issue = "none")]
pub mod verify {
    use super::*;

    #[cfg(all(kani, target_arch = "x86_64"))] // only called on x86
    #[kani::proof]
    #[kani::unwind(4)]
    pub fn check_small_slice_eq() {
        // TODO: ARR_SIZE can be `std::usize::MAX` with cbmc argument
        // `--arrays-uf-always`
        const ARR_SIZE: usize = 1000;
        let x: [u8; ARR_SIZE] = kani::any();
        let y: [u8; ARR_SIZE] = kani::any();
        let xs = kani::slice::any_slice_of_array(&x);
        let ys = kani::slice::any_slice_of_array(&y);
        kani::assume(xs.len() == ys.len());
        unsafe {
            small_slice_eq(xs, ys);
        }
    }

    #[cfg(all(kani, target_arch = "x86_64"))] // only called on x86
    #[kani::proof]
    #[kani::unwind(4)]
    pub fn check_small_slice_eq_empty() {
        let ptr_x = kani::any_where::<usize, _>(|val| *val != 0) as *const u8;
        let ptr_y = kani::any_where::<usize, _>(|val| *val != 0) as *const u8;
        kani::assume(ptr_x.is_aligned());
        kani::assume(ptr_y.is_aligned());
        assert_eq!(
            unsafe {
                small_slice_eq(
                    crate::slice::from_raw_parts(ptr_x, 0),
                    crate::slice::from_raw_parts(ptr_y, 0),
                )
            },
            true
        );
    }

    // ==================================================================
    // Challenge 20: verify safety of char-related Searcher methods
    //
    // For each searcher type we define a type invariant `C` and prove the
    // challenge's three criteria against the real, unmodified method
    // bodies:
    //   1. `into_searcher` establishes `C` (base-case harnesses);
    //   2. `C` implies the Searcher safety property: every returned index
    //      pair lies on UTF-8 char boundaries (asserted on the values the
    //      real methods return);
    //   3. every method preserves `C` (inductive-step harnesses that admit
    //      an arbitrary `C`-satisfying state — not just reachable ones —
    //      then run the real method and re-assert `C`).
    //
    // Accepted limitation: bounded haystack length, for the harnesses of
    // this section.
    //
    // The challenge asks for proofs over haystacks of arbitrary size.
    // The harnesses of this section are bounded in exactly one
    // dimension: the haystack is at most `HAYSTACK_BYTES` bytes long,
    // and every harness that unwinds a search loop carries the matching
    // `#[kani::unwind]` bound. The harnesses whose names end in
    // `_unbounded`, in the section at the end of this module, bound the
    // haystack by nothing and are outside everything this paragraph
    // says. Within the bound the proofs of this section are exhaustive:
    //   - every haystack: contents and length are symbolic, so every
    //     valid UTF-8 string of at most HAYSTACK_BYTES bytes, with every
    //     combination of the four UTF-8 width classes that fits, is one
    //     symbolic input;
    //   - every needle: an arbitrary `char` (`CharSearcher`), an arbitrary
    //     `[char; 2]` (`MultiCharEqSearcher` and the array and array
    //     reference wrappers), a slice of up to two arbitrary `char`s
    //     (`CharSliceSearcher`), or a closure comparing against an
    //     arbitrary `char` (`CharPredicateSearcher`);
    //   - every searcher state: the inductive-step harnesses start from
    //     an arbitrary `C`-satisfying state, a superset of the states any
    //     call sequence reaches, so they are unbounded in the number of
    //     calls made before the one under verification.
    //
    // Why HAYSTACK_BYTES = 5. A 4-byte (maximum-width) character plus one
    // neighbour is the smallest haystack in which every case the search
    // loops distinguish is reachable: every needle width; a memchr hit on
    // a continuation byte that is *not* the end of the needle, which
    // leaves `finger` mid-character for the next iteration (the
    // `EA 81 81` case discussed in `CharSearcher::next_match`); a match
    // preceded by such a false hit (a multi-iteration loop); the needle
    // partially overlapping the end of the search window; and "found
    // nothing". The `kani::cover`s in the harnesses witness that these
    // arms execute.
    //
    // Why the unwind bounds are sound. Every iteration of every loop
    // under verification moves a cursor by at least one byte
    // (`finger += index + 1` / `finger_back = index` in the memchr loops;
    // `next`/`next_back` consume one whole character in the trait
    // defaults), so over a haystack of at most HAYSTACK_BYTES bytes a
    // loop runs at most HAYSTACK_BYTES + 1 iterations and the bound
    // HAYSTACK_BYTES + 2 unwinds it completely. Kani checks this: a bound
    // that is too small fails the unwinding assertion rather than
    // silently truncating the proof.
    //
    // Which loops the bound is still needed for. Four of the loops
    // under verification are the generic `Searcher`/`ReverseSearcher`
    // trait defaults (`next_match`, `next_reject`, `next_match_back`,
    // `next_reject_back`), which loop over `self.next()`/`next_back()`.
    // A loop invariant strong enough to re-enter `self.next()` safely
    // must state the concrete searcher's `C`, which a generic trait body
    // cannot name without changing shipped trait code. The unbounded
    // argument for those loops is the inductive-step harnesses on
    // `next`/`next_back` (the per-iteration lemma the loops need: one
    // step from any `C`-state returns a boundary-valid range and
    // re-establishes `C`) together with the bounded end-to-end harnesses
    // that run the real default bodies. The two remaining loops,
    // `CharSearcher::next_match`/`next_match_back`, are unwound within
    // the same bound by the harnesses of this section. The pair of
    // `_unbounded` harnesses at the end of this module abstracts them by
    // an invariant instead, over a haystack whose length no constant
    // bounds, by running `next_match_contracted` and
    // `next_match_back_contracted`, which are those two bodies with an
    // invariant on the loop and nothing else changed.
    //
    // Nothing outside this module changes. `pattern.rs` outside
    // `pub mod verify` is byte identical to `main`, so a harness anywhere
    // in the repository sees the searcher bodies it saw before, and what
    // the two match harnesses here check on exit they check by asserting
    // it rather than by a contract on the shipped method. The price is
    // that the two abstracted proofs run a copy, which a reader checks by
    // diffing it against the body beside it.
    //
    // What a harness running either match body has to attach. The slice
    // comparison `slice == &self.utf8_encoded[..]` lowers to the model
    // checker's own `memcmp`, whose loop is unwound to the length
    // compared and whose locals are linked in after a loop's write set is
    // inferred. A harness over a bounded haystack carries an unwind bound
    // that covers it, or attaches `standin_slice_eq` to
    // `<[u8] as crate::cmp::PartialEq<[u8]>>::eq`, and a harness over a
    // haystack of any length must attach it.
    // ==================================================================

    /// Maximum haystack length in bytes for the harnesses of this section
    /// (see the section comment). 5 fits a 4-byte (maximum-width)
    /// character plus a neighbour, so every UTF-8 width class and every
    /// arm of the search loops is reachable. Every loop under
    /// verification here advances a cursor by at least one byte per
    /// iteration, so an unwind bound of `HAYSTACK_BYTES + 2` (the
    /// `#[kani::unwind]` literals of this section are at least that)
    /// unwinds it completely: at most HAYSTACK_BYTES + 1 iterations, plus
    /// one for the unwinding assertion.
    const HAYSTACK_BYTES: usize = 5;

    /// An arbitrary UTF-8 string of 0..=N bytes written into a
    /// caller-owned buffer, built constructively as a concatenation of
    /// up to N symbolic `char`s — every valid UTF-8 string of at most N
    /// bytes is reachable, multibyte characters included. Constructive
    /// generation is used instead of filtering `kani::any()` bytes
    /// through `from_utf8`, because under CI's `-Z loop-contracts` the
    /// loop invariants inside `run_utf8_validation` abstract the
    /// validator's loops, making its *functional* result unreliable as
    /// a filter (and the constructive form is cheaper for the solver).
    fn symbolic_str<const N: usize>(buf: &mut [u8; N]) -> &str {
        let mut len = 0usize;
        let mut i = 0;
        while i < N {
            if kani::any() {
                let c: char = kani::any();
                let w = c.len_utf8();
                if len + w <= N {
                    c.encode_utf8(&mut buf[len..]);
                    len += w;
                }
            }
            i += 1;
        }
        // SAFETY: `buf[..len]` is a concatenation of UTF-8 encodings of
        // `char`s, hence valid UTF-8 by construction.
        unsafe { crate::str::from_utf8_unchecked(&buf[..len]) }
    }

    // ------------------------------------------------------------------
    // Stubs for memchr/memrchr.
    //
    // Challenge 20 allows assuming "the safety and functional correctness
    // of all functions in the slice module", which covers
    // `core::slice::memchr::{memchr,memrchr}`. Following the stub pattern
    // accepted in PR #544, these are *semantically identical
    // implementations* of the first/last-occurrence contract: no
    // nondeterminism, no `kani::assume`, replacing only the optimized
    // word-at-a-time scan, which CBMC unwinds poorly. They are applied
    // per-harness, only where the real call graph reaches
    // memchr/memrchr (`CharSearcher::next_match` / `next_match_back`).
    //
    // Both are written as a chain of comparisons rather than as a scan
    // loop. A scan loop has a cursor the model checker writes, and where
    // the caller's own loop carries a contract that cursor is reported
    // as a write the contract does not cover, because the callee's
    // locals are linked in after the write set is inferred. The chain
    // covers every index a `HAYSTACK_BYTES` byte haystack has, and a
    // longer slice is a failing assertion rather than a silent hole.
    // ------------------------------------------------------------------

    fn stub_memchr(x: u8, text: &[u8]) -> Option<usize> {
        let n = text.len();
        assert!(n <= HAYSTACK_BYTES);
        if n > 0 && text[0] == x {
            return Some(0);
        }
        if n > 1 && text[1] == x {
            return Some(1);
        }
        if n > 2 && text[2] == x {
            return Some(2);
        }
        if n > 3 && text[3] == x {
            return Some(3);
        }
        if n > 4 && text[4] == x {
            return Some(4);
        }
        None
    }

    fn stub_memrchr(x: u8, text: &[u8]) -> Option<usize> {
        let n = text.len();
        assert!(n <= HAYSTACK_BYTES);
        if n > 4 && text[4] == x {
            return Some(4);
        }
        if n > 3 && text[3] == x {
            return Some(3);
        }
        if n > 2 && text[2] == x {
            return Some(2);
        }
        if n > 1 && text[1] == x {
            return Some(1);
        }
        if n > 0 && text[0] == x {
            return Some(0);
        }
        None
    }

    /// Stands in for the `PartialEq` comparison of two byte slices, which
    /// lowers to the model checker's own comparison model. That model's
    /// loop is unwound to the length of the slices compared, and its
    /// locals are linked in after a loop's write set is inferred, so a
    /// comparison inside a loop that carries a contract fails the write
    /// set check and a comparison over a symbolic length is unbounded.
    ///
    /// A `CharSearcher` compares against its needle encoding, which is at
    /// most four bytes, so the comparison is written out at that width and
    /// reaches no loop. The width is asserted rather than assumed, so a
    /// caller comparing anything longer is a failing check and not a
    /// silent hole.
    ///
    /// The slice `PartialEq` impl defines only `eq`, so a `!=` on byte
    /// slices reaches it through the default `ne` and is stood in for as
    /// well. Both bodies under verification here compare with `==`.
    fn standin_slice_eq<T: crate::cmp::PartialEq<U>, U>(a: &[T], b: &[U]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        let n = a.len();
        assert!(n <= 4);
        (n < 1 || a[0] == b[0])
            && (n < 2 || a[1] == b[1])
            && (n < 3 || a[2] == b[2])
            && (n < 4 || a[3] == b[3])
    }

    // ------------------------------------------------------------------
    // CharSearcher
    // ------------------------------------------------------------------

    /// Type invariant `C` for `CharSearcher` (the condition of challenge
    /// criterion 2): both fingers are in-bounds char boundaries of the
    /// haystack in the right order, and the needle metadata is the true
    /// UTF-8 encoding of the needle. (Inside `next_match`/`next_match_back`
    /// the fingers may transiently leave boundaries — the documented
    /// mid-loop state — but every public method must restore `C` on exit,
    /// which is exactly what these harnesses check.)
    pub fn type_invariant_cs(s: &CharSearcher<'_>) -> bool {
        let mut enc = [0u8; 4];
        let enc_len = s.needle.encode_utf8(&mut enc).len();
        s.finger <= s.finger_back
            && s.finger_back <= s.haystack.len()
            && s.haystack.is_char_boundary(s.finger)
            && s.haystack.is_char_boundary(s.finger_back)
            && s.utf8_size() == enc_len
            // byte-wise rather than `==` on the slices, which lowers to
            // CBMC's `memcmp` loop and would force an unwind bound on
            // every harness that states `C` (`enc_len >= 1` always)
            && s.utf8_encoded[0] == enc[0]
            && (enc_len < 2 || s.utf8_encoded[1] == enc[1])
            && (enc_len < 3 || s.utf8_encoded[2] == enc[2])
            && (enc_len < 4 || s.utf8_encoded[3] == enc[3])
    }

    /// An arbitrary `CharSearcher` state satisfying `C` — the induction
    /// hypothesis for the step harnesses. This covers every
    /// `C`-satisfying state, a superset of the states reachable by call
    /// sequences from `into_searcher` (whose base case is
    /// `verify_cs_into_searcher`). The needle buffer starts symbolic and
    /// `encode_utf8` writes only its first `utf8_size` bytes, so the bytes
    /// above the encoding stay arbitrary, which is what `C` leaves free.
    pub fn any_char_searcher(haystack: &str) -> CharSearcher<'_> {
        let needle: char = kani::any();
        let mut utf8_encoded: [u8; 4] = kani::any();
        let utf8_size = needle.encode_utf8(&mut utf8_encoded).len() as u8;
        let finger: usize = kani::any();
        let finger_back: usize = kani::any();
        kani::assume(finger <= finger_back && finger_back <= haystack.len());
        kani::cover(true, "a finger pair finger <= finger_back <= haystack.len() exists");
        kani::assume(haystack.is_char_boundary(finger));
        kani::cover(true, "the forward finger is also a char boundary");
        kani::assume(haystack.is_char_boundary(finger_back));
        kani::cover(true, "the backward finger is also a char boundary");
        CharSearcher { haystack, finger, finger_back, needle, utf8_size, utf8_encoded }
    }

    /// Everything a match method must leave alone: the haystack it holds
    /// and all three pieces of needle metadata. `C` pins `utf8_encoded`
    /// only up to the needle's own width, and pins the haystack not at
    /// all, so a write above that width or to the haystack reference is
    /// invisible to `C` and visible here.
    fn assert_only_cursors_written(s: &CharSearcher<'_>, entry: &CharSearcher<'_>) {
        assert!(s.haystack.as_ptr() == entry.haystack.as_ptr());
        assert!(s.haystack.len() == entry.haystack.len());
        assert!(s.needle == entry.needle);
        assert!(s.utf8_size == entry.utf8_size);
        assert!(s.utf8_encoded == entry.utf8_encoded);
    }

    /// Criterion 2's safety property for a returned index pair.
    pub fn assert_valid_range(haystack: &str, a: usize, b: usize) {
        assert!(a <= b && b <= haystack.len());
        assert!(haystack.is_char_boundary(a));
        assert!(haystack.is_char_boundary(b));
    }

    /// `CharSearcher::finger`, for invariants stated outside this module
    /// (the fields are private to `str::pattern`).
    pub fn cs_finger(s: &CharSearcher<'_>) -> usize {
        s.finger
    }

    /// `CharSearcher::finger_back`, for invariants stated outside this module.
    pub fn cs_finger_back(s: &CharSearcher<'_>) -> usize {
        s.finger_back
    }

    /// `CharSearcher::needle`, for invariants stated outside this module.
    pub fn cs_needle(s: &CharSearcher<'_>) -> char {
        s.needle
    }

    /// Criterion 1: `char::into_searcher` establishes `C`.
    #[kani::proof]
    #[kani::unwind(8)]
    pub fn verify_cs_into_searcher() {
        let mut buf = [0u8; HAYSTACK_BYTES];
        let haystack = symbolic_str(&mut buf);
        let needle: char = kani::any();
        let searcher = needle.into_searcher(haystack);
        assert!(type_invariant_cs(&searcher));
        assert!(searcher.finger == 0);
        assert!(searcher.finger_back == haystack.len());
    }

    /// Criteria 2+3 for the real `CharSearcher::next`.
    #[kani::proof]
    #[kani::unwind(8)]
    pub fn verify_cs_next() {
        let mut buf = [0u8; HAYSTACK_BYTES];
        let haystack = symbolic_str(&mut buf);
        let mut s = any_char_searcher(haystack);
        match s.next() {
            SearchStep::Match(a, b) | SearchStep::Reject(a, b) => {
                assert_valid_range(haystack, a, b);
                kani::cover(true, "next returned Match or Reject");
            }
            SearchStep::Done => kani::cover(true, "next returned Done"),
        }
        assert!(type_invariant_cs(&s));
    }

    /// Criteria 2+3 for the real `CharSearcher::next_back`.
    #[kani::proof]
    #[kani::unwind(8)]
    pub fn verify_cs_next_back() {
        let mut buf = [0u8; HAYSTACK_BYTES];
        let haystack = symbolic_str(&mut buf);
        let mut s = any_char_searcher(haystack);
        match s.next_back() {
            SearchStep::Match(a, b) | SearchStep::Reject(a, b) => {
                assert_valid_range(haystack, a, b);
                kani::cover(true, "next_back returned Match or Reject");
            }
            SearchStep::Done => kani::cover(true, "next_back returned Done"),
        }
        assert!(type_invariant_cs(&s));
    }

    /// Criteria 2 and 3 for the real `CharSearcher::next_match` over a
    /// haystack of at most `HAYSTACK_BYTES` bytes. Two things are replaced
    /// in it: memchr by the semantically identical `stub_memchr`, and the
    /// needle comparison by `standin_slice_eq`, which computes the same
    /// answer at the widths a needle has and asserts rather than models
    /// any width above them. Every loop iteration advances `finger` by at
    /// least one byte, so the unwind bound fully unwinds the search.
    #[kani::proof]
    #[kani::unwind(7)]
    #[kani::stub(crate::slice::memchr::memchr, stub_memchr)]
    #[kani::stub(<[u8] as crate::cmp::PartialEq<[u8]>>::eq, standin_slice_eq)]
    pub fn verify_cs_next_match() {
        let mut buf = [0u8; HAYSTACK_BYTES];
        let haystack = symbolic_str(&mut buf);
        let mut s = any_char_searcher(haystack);
        let entry_state = s.clone();
        let entry_finger = s.finger;
        let entry_back = s.finger_back;
        // Four of the five cases the section comment says a five byte
        // haystack makes reachable, witnessed on the entry state that
        // decides them, plus one the section comment does not list, a hit
        // too near the front for the needle to fit before it. The needle
        // running off the end of the search window has no witness here.
        // `first_hit` is the position the scan's first `memchr` returns,
        // so it is what the loop's first iteration branches on.
        let width = s.utf8_size();
        let last_byte = s.utf8_encoded[width - 1];
        let (entry, stop) = (s.finger, s.finger_back);
        let bytes = haystack.as_bytes();
        let mut first_hit = stop;
        let mut i = entry;
        while i < stop {
            if bytes[i] == last_byte && first_hit == stop {
                first_hit = i;
            }
            i += 1;
        }
        kani::cover(width == 1, "a one byte needle");
        kani::cover(width == 2, "a two byte needle");
        kani::cover(width == 3, "a three byte needle");
        kani::cover(width == 4, "a four byte needle");
        kani::cover(
            first_hit < stop && !haystack.is_char_boundary(first_hit + 1),
            "the first hit is a continuation byte, leaving finger mid character",
        );
        kani::cover(
            first_hit < stop && first_hit + 1 < width,
            "the first hit is too near the start for the needle to fit",
        );
        match s.next_match() {
            Some((a, b)) => {
                assert_valid_range(haystack, a, b);
                assert!(entry_finger <= a);
                assert!(a < b);
                assert!(b == s.finger);
                assert!(b <= entry_back);
                assert!(b - a == s.utf8_size());
                kani::cover(true, "next_match found the needle");
                kani::cover(
                    first_hit + 1 < b,
                    "a match reached after a hit that was not the needle's end",
                );
            }
            None => {
                assert!(s.finger == entry_back);
                kani::cover(true, "next_match found nothing");
            }
        }
        // The cursor this method does not write, and the rest of the state.
        assert!(s.finger_back == entry_back);
        assert_only_cursors_written(&s, &entry_state);
        assert!(type_invariant_cs(&s));
    }

    /// Criteria 2 and 3 for the real `CharSearcher::next_match_back` over
    /// a haystack of at most `HAYSTACK_BYTES` bytes, with memrchr replaced
    /// by the semantically identical `stub_memrchr` and the needle
    /// comparison by `standin_slice_eq`. Every iteration decreases
    /// `finger_back` by at least one byte, so the unwind bound fully
    /// unwinds the search.
    #[kani::proof]
    #[kani::unwind(16)]
    #[kani::stub(crate::slice::memchr::memrchr, stub_memrchr)]
    #[kani::stub(<[u8] as crate::cmp::PartialEq<[u8]>>::eq, standin_slice_eq)]
    pub fn verify_cs_next_match_back() {
        let mut buf = [0u8; HAYSTACK_BYTES];
        let haystack = symbolic_str(&mut buf);
        let mut s = any_char_searcher(haystack);
        let entry_state = s.clone();
        let entry_finger = s.finger;
        let entry_back = s.finger_back;
        match s.next_match_back() {
            Some((a, b)) => {
                assert_valid_range(haystack, a, b);
                assert!(a == s.finger_back);
                assert!(a < b);
                assert!(b - a == s.utf8_size());
                assert!(b <= entry_back);
                assert!(entry_finger <= a);
                kani::cover(true, "next_match_back found the needle");
            }
            None => {
                assert!(s.finger_back == entry_finger);
                kani::cover(true, "next_match_back found nothing");
            }
        }
        // The cursor this method does not write, and the rest of the state.
        assert!(s.finger == entry_finger);
        assert_only_cursors_written(&s, &entry_state);
        assert!(type_invariant_cs(&s));
    }

    /// Criteria 2+3 for `CharSearcher::next_reject` — the real trait
    /// default, looping over the real `next()`. Each `next()` consumes at
    /// least one byte, so the unwind bound fully unwinds the loop.
    #[kani::proof]
    #[kani::unwind(7)]
    pub fn verify_cs_next_reject() {
        let mut buf = [0u8; HAYSTACK_BYTES];
        let haystack = symbolic_str(&mut buf);
        let mut s = any_char_searcher(haystack);
        if let Some((a, b)) = s.next_reject() {
            assert_valid_range(haystack, a, b);
            kani::cover(true, "next_reject returned a range");
        }
        assert!(type_invariant_cs(&s));
    }

    /// Criteria 2+3 for `CharSearcher::next_reject_back` — the real trait
    /// default over the real `next_back()`.
    #[kani::proof]
    #[kani::unwind(7)]
    pub fn verify_cs_next_reject_back() {
        let mut buf = [0u8; HAYSTACK_BYTES];
        let haystack = symbolic_str(&mut buf);
        let mut s = any_char_searcher(haystack);
        if let Some((a, b)) = s.next_reject_back() {
            assert_valid_range(haystack, a, b);
            kani::cover(true, "next_reject_back returned a range");
        }
        assert!(type_invariant_cs(&s));
    }

    /// From-creation run to `Done`: every step of the real `next()` on a
    /// freshly created searcher yields boundary-valid ranges and
    /// preserves `C` (criteria 1+2+3 composed).
    #[kani::proof]
    #[kani::unwind(7)]
    pub fn verify_cs_search_to_done() {
        let mut buf = [0u8; HAYSTACK_BYTES];
        let haystack = symbolic_str(&mut buf);
        let needle: char = kani::any();
        let mut s = needle.into_searcher(haystack);
        let mut steps = 0usize;
        loop {
            match s.next() {
                SearchStep::Match(a, b) | SearchStep::Reject(a, b) => {
                    assert_valid_range(haystack, a, b);
                    steps += 1;
                }
                SearchStep::Done => break,
            }
            assert!(type_invariant_cs(&s));
        }
        // Counted, because a cover on `true` here is reached by the empty
        // haystack, whose first `next` is already `Done`.
        kani::cover(steps >= 2, "two or more steps ran before Done");
    }

    // ------------------------------------------------------------------
    // MultiCharEqSearcher (and its four delegating wrapper searchers)
    // ------------------------------------------------------------------

    /// Type invariant `C` for `MultiCharEqSearcher`: the `CharIndices`
    /// iterator views exactly the haystack subrange
    /// `[front, front + rem)`, and both endpoints are char boundaries.
    /// This is what makes the real `next`/`next_back` (and the trait
    /// defaults built on them) return boundary-valid indices: `next()`
    /// yields `front` and `next_back()` yields `front + rem` positions,
    /// and `Chars`/`CharIndices` step through whole characters.
    fn type_invariant_mces<C: MultiCharEq>(s: &MultiCharEqSearcher<'_, C>) -> bool {
        let front = s.char_indices.front_offset;
        let rem = s.char_indices.iter.iter.len();
        front + rem <= s.haystack.len()
            && s.haystack.is_char_boundary(front)
            && s.haystack.is_char_boundary(front + rem)
            && s.char_indices.iter.iter.as_slice().as_ptr().addr()
                == s.haystack.as_ptr().addr() + front
    }

    /// An arbitrary `C`-satisfying `MultiCharEqSearcher` state over a
    /// supplied `MultiCharEq` instance, the induction hypothesis for the
    /// step harnesses. A wrapper type's invariant is the wrapped
    /// searcher's `C`, so the instance is a parameter and the rest of the
    /// state is unconstrained beyond `C`.
    fn any_mces_for<C: MultiCharEq>(haystack: &str, char_eq: C) -> MultiCharEqSearcher<'_, C> {
        let k: usize = kani::any();
        let j: usize = kani::any();
        kani::assume(k <= j && j <= haystack.len());
        kani::cover(true, "a window k <= j <= haystack.len() exists");
        kani::assume(haystack.is_char_boundary(k));
        kani::cover(true, "the window's start is also a char boundary");
        kani::assume(haystack.is_char_boundary(j));
        kani::cover(true, "the window's end is also a char boundary");
        // SAFETY: k <= j <= len and both are char boundaries, assumed
        // above. get_unchecked keeps the slice-error panic path out of
        // the CBMC formula.
        let sub = unsafe { haystack.get_unchecked(k..j) };
        let char_indices = crate::str::CharIndices { front_offset: k, iter: sub.chars() };
        unsafe { super::step_inv::WITNESS = usize::MAX };
        MultiCharEqSearcher { char_eq, haystack, char_indices }
    }

    /// The haystack subrange a `MultiCharEqSearcher` has still to look
    /// at, as a pair of byte offsets. A freshly created searcher views
    /// the whole haystack, which the four wrapper `into_searcher`
    /// harnesses and `verify_mces_into_searcher` assert.
    fn mces_window<C: MultiCharEq>(s: &MultiCharEqSearcher<'_, C>) -> (usize, usize) {
        let front = s.char_indices.front_offset;
        (front, front + s.char_indices.iter.iter.len())
    }

    /// The one character a step's returned range covers, and an assertion
    /// that it covers exactly one. The callers below use it to check that
    /// a `Match` range holds a character the pattern accepts and a
    /// `Reject` range one it does not, against the harness's own copy of
    /// the pattern rather than against the searcher's. Without that,
    /// nothing in this file tells a searcher that accepts every character
    /// from one that accepts the right ones: every index would still be a
    /// boundary and every state would still satisfy `C`.
    fn step_char(haystack: &str, a: usize, b: usize) -> char {
        assert!(a < b, "a step's range is not empty");
        // SAFETY: `a <= b <= haystack.len()` and both are char boundaries.
        // Every caller checks this with `assert_valid_range` in the same
        // arm, so a state that violates it is reported as an assertion
        // failure rather than passing silently.
        let mut it = unsafe { haystack.get_unchecked(a..b) }.chars();
        match it.next() {
            Some(c) => {
                assert!(it.next().is_none(), "a step's range covers one character");
                c
            }
            None => panic!("a step's range covers at least one character"),
        }
    }

    /// The four remaining challenge searcher types
    /// (`CharArraySearcher`, `CharArrayRefSearcher`, `CharSliceSearcher`,
    /// `CharPredicateSearcher`) are `pattern_methods!` newtype delegations
    /// to `MultiCharEqSearcher`, so their invariant is the wrapped
    /// searcher's `C` and all six methods delegate to the same bodies the
    /// `MultiCharEqSearcher` harnesses run. These two check the delegation
    /// itself end to end for the array wrapper. The other three wrappers
    /// expand from the same macro with a different `MultiCharEq` instance,
    /// and `matches` is a pure safe predicate in all four.
    #[kani::proof]
    #[kani::unwind(7)]
    pub fn verify_char_array_searcher_delegation() {
        let mut buf = [0u8; HAYSTACK_BYTES];
        let haystack = symbolic_str(&mut buf);
        let chars: [char; 2] = kani::any();
        let mut s = chars.into_searcher(haystack);
        unsafe { super::step_inv::WITNESS = usize::MAX };
        assert!(type_invariant_mces(&s.0));
        match s.next() {
            SearchStep::Match(a, b) | SearchStep::Reject(a, b) => {
                assert_valid_range(haystack, a, b)
            }
            SearchStep::Done => {}
        }
        if let Some((a, b)) = s.next_match() {
            assert_valid_range(haystack, a, b);
        }
        assert!(type_invariant_mces(&s.0));
    }

    #[kani::proof]
    #[kani::unwind(7)]
    pub fn verify_char_array_searcher_delegation_back() {
        let mut buf = [0u8; HAYSTACK_BYTES];
        let haystack = symbolic_str(&mut buf);
        let chars: [char; 2] = kani::any();
        let mut s = chars.into_searcher(haystack);
        unsafe { super::step_inv::WITNESS = usize::MAX };
        match s.next_back() {
            SearchStep::Match(a, b) | SearchStep::Reject(a, b) => {
                assert_valid_range(haystack, a, b)
            }
            SearchStep::Done => {}
        }
        if let Some((a, b)) = s.next_match_back() {
            assert_valid_range(haystack, a, b);
        }
        assert!(type_invariant_mces(&s.0));
    }

    // ------------------------------------------------------------------
    // One harness per enumerated function per searcher type
    //
    // `CharArraySearcher`, `CharArrayRefSearcher`, `CharSliceSearcher` and
    // `CharPredicateSearcher` are newtypes around `MultiCharEqSearcher`,
    // so the condition `C` for each of them is the wrapped searcher's `C`.
    // Their `Searcher` and `ReverseSearcher` methods delegate through
    // `searcher_methods!` and their `into_searcher` through
    // `pattern_methods!`. The two combined harnesses above drive the array
    // wrapper end to end from creation. The harnesses below give every
    // function the challenge enumerates, for `MultiCharEqSearcher` and
    // for every one of the four wrapper types, a harness of its own. The
    // challenge's own list spells the last of the six `next_back_reject`,
    // which is the method Rust names `next_reject_back`.
    //
    // Each step harness starts from an arbitrary `C`-satisfying wrapped
    // state rather than from a freshly created searcher, which is what
    // criterion 3 quantifies over: the state before the call is any state
    // satisfying `C`, a superset of the states reachable by any sequence
    // of calls from `into_searcher`, whose own base case is the
    // `into_searcher` harness of the same type.
    //
    // What is fixed in each instantiation. `MultiCharEqSearcher<'a, C>`,
    // `CharArraySearcher<'a, N>` and `CharArrayRefSearcher<'a, 'b, N>`
    // are verified at `[char; 2]` and `N == 2`, `CharSliceSearcher<'a,
    // 'b>` at a slice of symbolic length up to two, and
    // `CharPredicateSearcher<'a, F>` at a closure comparing against a
    // symbolic `char`. The array, array reference and slice instances of
    // `MultiCharEq::matches` are `contains`, and the predicate instance is
    // the harness's own closure, so which characters a step accepts is
    // decided by a pure comparison in all four.
    //
    // Bounds. `HAYSTACK_BYTES` and the `#[kani::unwind]` literals are the
    // ones the section comment at the top of this module derives.
    // ------------------------------------------------------------------

    /// Every enumerated function of one searcher type, one harness each.
    ///
    /// The call site names the type's name for the messages, the haystack
    /// binding, the statements that build its pattern value, an expression
    /// for an arbitrary `C`-satisfying state, an expression for a freshly
    /// created searcher, the projection from the value a call site holds
    /// to the wrapped `MultiCharEqSearcher`, the predicate the harness
    /// holds a step to, and the seven harness names. The names are written
    /// out at every call site, so the verifier reports each harness under
    /// the name it is claimed by.
    macro_rules! wrapper_harnesses {
        (
            @option $ty:literal, $hay:ident, { $($setup:tt)* }, $state:expr,
            |$s:ident| $wrapped:expr, $f:ident, $m:ident
        ) => {
            #[doc = concat!("Criteria 2 and 3 for `", $ty, "::", stringify!($m), "`.")]
            #[kani::proof]
            #[kani::unwind(7)]
            pub fn $f() {
                let mut buf = [0u8; HAYSTACK_BYTES];
                let $hay = symbolic_str(&mut buf);
                $($setup)*
                let mut $s = $state;
                assert!(type_invariant_mces($wrapped));
                match $s.$m() {
                    Some((a, b)) => {
                        assert_valid_range($hay, a, b);
                        kani::cover(
                            true,
                            concat!($ty, "::", stringify!($m), " returned a range"),
                        );
                    }
                    None => kani::cover(
                        true,
                        concat!($ty, "::", stringify!($m), " returned nothing"),
                    ),
                }
                assert!(type_invariant_mces($wrapped));
            }
        };
        (
            searcher: $ty:literal,
            haystack: $hay:ident,
            pattern: { $($setup:tt)* },
            state: $state:expr,
            created: $created:expr,
            wrapped: |$s:ident| $wrapped:expr,
            accepts: |$c:ident| $accepts:expr,
            into_searcher: $f_into:ident,
            next: $f_next:ident,
            next_back: $f_next_back:ident,
            next_match: $f_next_match:ident,
            next_match_back: $f_next_match_back:ident,
            next_reject: $f_next_reject:ident,
            next_reject_back: $f_next_reject_back:ident,
        ) => {
            #[doc = concat!("Criterion 1: `", $ty, "::into_searcher` establishes `C`.")]
            #[kani::proof]
            pub fn $f_into() {
                let mut buf = [0u8; HAYSTACK_BYTES];
                let $hay = symbolic_str(&mut buf);
                $($setup)*
                let $s = $created;
                assert!(type_invariant_mces($wrapped));
                assert!(mces_window($wrapped) == (0, $hay.len()));
            }

            #[doc = concat!(
                "Criteria 2 and 3 for `", $ty,
                "::next`, and the step's own discrimination, per `step_char`.",
            )]
            #[kani::proof]
            #[kani::unwind(7)]
            pub fn $f_next() {
                let mut buf = [0u8; HAYSTACK_BYTES];
                let $hay = symbolic_str(&mut buf);
                $($setup)*
                let mut $s = $state;
                assert!(type_invariant_mces($wrapped));
                match $s.next() {
                    SearchStep::Match(a, b) => {
                        assert_valid_range($hay, a, b);
                        let $c = step_char($hay, a, b);
                        assert!($accepts);
                        kani::cover(true, concat!($ty, "::next returned Match"));
                    }
                    SearchStep::Reject(a, b) => {
                        assert_valid_range($hay, a, b);
                        let $c = step_char($hay, a, b);
                        assert!(!($accepts));
                        kani::cover(true, concat!($ty, "::next returned Reject"));
                    }
                    SearchStep::Done => {
                        kani::cover(true, concat!($ty, "::next returned Done"))
                    }
                }
                assert!(type_invariant_mces($wrapped));
            }

            #[doc = concat!("Criteria 2 and 3 for `", $ty, "::next_back`.")]
            #[kani::proof]
            #[kani::unwind(7)]
            pub fn $f_next_back() {
                let mut buf = [0u8; HAYSTACK_BYTES];
                let $hay = symbolic_str(&mut buf);
                $($setup)*
                let mut $s = $state;
                assert!(type_invariant_mces($wrapped));
                match $s.next_back() {
                    SearchStep::Match(a, b) | SearchStep::Reject(a, b) => {
                        assert_valid_range($hay, a, b);
                        kani::cover(true, concat!($ty, "::next_back returned Match or Reject"));
                    }
                    SearchStep::Done => {
                        kani::cover(true, concat!($ty, "::next_back returned Done"))
                    }
                }
                assert!(type_invariant_mces($wrapped));
            }

            wrapper_harnesses!(
                @option $ty, $hay, { $($setup)* }, $state, |$s| $wrapped,
                $f_next_match, next_match
            );
            wrapper_harnesses!(
                @option $ty, $hay, { $($setup)* }, $state, |$s| $wrapped,
                $f_next_match_back, next_match_back
            );
            wrapper_harnesses!(
                @option $ty, $hay, { $($setup)* }, $state, |$s| $wrapped,
                $f_next_reject, next_reject
            );
            wrapper_harnesses!(
                @option $ty, $hay, { $($setup)* }, $state, |$s| $wrapped,
                $f_next_reject_back, next_reject_back
            );
        };
    }

    wrapper_harnesses! {
        searcher: "MultiCharEqSearcher",
        haystack: haystack,
        pattern: { let chars: [char; 2] = kani::any(); },
        state: any_mces_for(haystack, chars),
        created: MultiCharEqPattern(chars).into_searcher(haystack),
        wrapped: |s| &s,
        accepts: |c| chars.contains(&c),
        into_searcher: verify_mces_into_searcher,
        next: verify_mces_next,
        next_back: verify_mces_next_back,
        next_match: verify_mces_next_match,
        next_match_back: verify_mces_next_match_back,
        next_reject: verify_mces_next_reject,
        next_reject_back: verify_mces_next_reject_back,
    }

    wrapper_harnesses! {
        searcher: "CharArraySearcher",
        haystack: haystack,
        pattern: { let chars: [char; 2] = kani::any(); },
        state: CharArraySearcher(any_mces_for(haystack, chars)),
        created: chars.into_searcher(haystack),
        wrapped: |s| &s.0,
        accepts: |c| chars.contains(&c),
        into_searcher: verify_ca_into_searcher,
        next: verify_ca_next,
        next_back: verify_ca_next_back,
        next_match: verify_ca_next_match,
        next_match_back: verify_ca_next_match_back,
        next_reject: verify_ca_next_reject,
        next_reject_back: verify_ca_next_reject_back,
    }

    wrapper_harnesses! {
        searcher: "CharArrayRefSearcher",
        haystack: haystack,
        pattern: { let chars: [char; 2] = kani::any(); },
        state: CharArrayRefSearcher(any_mces_for(haystack, &chars)),
        created: (&chars).into_searcher(haystack),
        wrapped: |s| &s.0,
        accepts: |c| chars.contains(&c),
        into_searcher: verify_car_into_searcher,
        next: verify_car_next,
        next_back: verify_car_next_back,
        next_match: verify_car_next_match,
        next_match_back: verify_car_next_match_back,
        next_reject: verify_car_next_reject,
        next_reject_back: verify_car_next_reject_back,
    }

    wrapper_harnesses! {
        searcher: "CharSliceSearcher",
        haystack: haystack,
        pattern: {
            let chars: [char; 2] = kani::any();
            let n: usize = kani::any();
            kani::assume(n <= 2);
        },
        state: CharSliceSearcher(any_mces_for(haystack, &chars[..n])),
        created: (&chars[..n]).into_searcher(haystack),
        wrapped: |s| &s.0,
        accepts: |c| chars[..n].contains(&c),
        into_searcher: verify_csl_into_searcher,
        next: verify_csl_next,
        next_back: verify_csl_next_back,
        next_match: verify_csl_next_match,
        next_match_back: verify_csl_next_match_back,
        next_reject: verify_csl_next_reject,
        next_reject_back: verify_csl_next_reject_back,
    }

    wrapper_harnesses! {
        searcher: "CharPredicateSearcher",
        haystack: haystack,
        pattern: { let accept: char = kani::any(); },
        state: CharPredicateSearcher(any_mces_for(haystack, move |c: char| c == accept)),
        created: (move |c: char| c == accept).into_searcher(haystack),
        wrapped: |s| &s.0,
        accepts: |c| c == accept,
        into_searcher: verify_cp_into_searcher,
        next: verify_cp_next,
        next_back: verify_cp_next_back,
        next_match: verify_cp_next_match,
        next_match_back: verify_cp_next_match_back,
        next_reject: verify_cp_next_reject,
        next_reject_back: verify_cp_next_reject_back,
    }

    // ==================================================================
    // Harnesses over a haystack whose length is not bounded
    //
    // The harnesses above run over a haystack of at most
    // `HAYSTACK_BYTES` bytes held in a stack array. The harnesses below
    // run over a haystack whose length is a symbolic `usize` carrying no
    // constant bound below the model's own, which `MODEL_OFFSET_BITS`
    // states. They cover the searcher's creation and its two single step
    // methods for every searcher type of this challenge, and the two
    // match methods of `CharSearcher`. What they do not cover is the
    // reject methods of every type and the match methods of the five
    // multi character types, which stay above at `HAYSTACK_BYTES`.
    //
    // Where the haystack comes from. `core` has no allocator, so the
    // buffer is obtained from the C allocator declared as a foreign
    // function, which the model checker models itself. Nothing here links
    // against a C library and nothing here depends on a global allocator.
    //
    // What is assumed about its bytes, and where. The buffer's bytes are
    // arbitrary, so the `str` built over them ranges over a superset of
    // the valid UTF-8 strings. Each harness then states one instance of
    // `utf8_character_at` where the offset its method reads begins a
    // character, or of `utf8_character_ends_at` where the method reads
    // the character ending a window. The challenge's Assumptions section
    // grants any UTF-8 string property of the haystack in as many words,
    // and an instance at one offset claims strictly less than validity
    // everywhere: it excludes no valid haystack and it admits haystacks
    // that are invalid elsewhere. Both predicates hold at every offset of
    // every valid UTF-8 string, which is what makes stating one at an
    // offset a method computed prune nothing the granted hypothesis does
    // not prune already.
    //
    // Why the fact is stated at an offset rather than over the whole
    // haystack. A statement over every offset of a haystack of symbolic
    // length needs a quantifier whose range is not a compile time
    // constant, which the back end this repository's script runs replaces
    // with a free variable, so it constrains nothing. The methods
    // verified here read a constant number of bytes at one offset, so an
    // instance at that offset is all they need. A haystack filtered
    // through `run_utf8_validation` would be unconstrained for a second
    // reason, since `-Z loop-contracts` abstracts that function's own
    // loops, and nothing here calls the validator.
    //
    // What carries the two `CharSearcher` match methods. Their loops run
    // once per scan hit, which a symbolic length leaves unbounded, so
    // each is run through the copy of it that carries an invariant,
    // `next_match_contracted` or `next_match_back_contracted`, and is
    // abstracted rather than unwound. Two stand ins keep the abstraction
    // tractable, `standin_scan` and `standin_slice_eq` below. Nothing in
    // this is visible outside this module: the shipped bodies carry no
    // invariant, so a harness anywhere else in the repository that runs
    // them is under no obligation this branch created.
    //
    // The `#[kani::unwind]` bounds below bound nothing about the
    // haystack. Fifteen of the twenty harnesses here carry one, the three
    // attribute sites of `unbounded_mces_harnesses!` at its five call
    // sites. What each bounds is the pattern's own `MultiCharEq::matches`
    // scan over the at most two characters the pattern holds, and a bound
    // of 4 unwinds it completely. A bound too small is a failing
    // unwinding assertion rather than a silently truncated proof.
    //
    // What is unbounded here and what is not. The haystack's length is
    // unbounded. The pattern is held at two characters or fewer, as it is
    // in the bounded harnesses above.
    //
    // The loop contracts runs pass the model checker an option that turns
    // off its side effect check for invariant expressions, so an
    // invariant that changed state would not be rejected. The three
    // invariants in this module read fields, bindings taken on entry and
    // two pure accessors, `utf8_size` and `len`, and change nothing.
    // ==================================================================

    unsafe extern "C" {
        /// The C allocator, declared rather than imported, because `core`
        /// names no allocator of its own. The model checker has its own
        /// model of this call, so a harness reaching it neither links
        /// against a C library nor depends on a global allocator.
        fn malloc(size: usize) -> *mut u8;
    }

    /// The largest allocation a loop's write set can be tracked over under
    /// the `--object-bits 12` that `scripts/run-kani.sh` passes on every
    /// verify path. At `1 << 52` a buffer written under a loop contract
    /// fails two checks inside the write set machinery, the offset bits
    /// overflow on its upper bound and the size against the model's own
    /// maximum allocation size. The constant is the tool's, not the
    /// property's: `1 << 51` bytes is about 2.25 petabytes.
    const MODEL_OFFSET_BITS: u32 = 51;

    /// A haystack whose length is a symbolic `usize` carrying no constant
    /// bound below the model's own, every byte of it written before any of
    /// it is read. The written value is arbitrary, so the string still
    /// ranges over a superset of the valid UTF-8 strings of that length,
    /// and what each harness needs of the bytes is stated by
    /// `utf8_character_at` at the one offset the method under verification
    /// reads.
    ///
    /// The buffer is written twice. The single `write_bytes` sets every
    /// byte to one arbitrary value in one step, which is the form the
    /// memory initialization checker follows over a symbolic length. The
    /// loop after it gives each byte its own arbitrary value, and it
    /// carries an invariant rather than an unwind bound because a symbolic
    /// length bounds it by nothing.
    fn unbounded_haystack() -> &'static str {
        let n: usize = kani::any();
        // The tool's pointer encoding, not a bound on any property being
        // verified. The empty haystack is admitted, and the cover below
        // says it is reachable.
        kani::assume(n < (1usize << MODEL_OFFSET_BITS));
        let p = unsafe { malloc(n) };
        kani::assume(!p.is_null());
        // SAFETY: the allocation succeeded and is `n` bytes long.
        unsafe { crate::ptr::write_bytes(p, kani::any(), n) };
        let mut i = 0usize;
        #[safety::loop_invariant(i <= n)]
        while i < n {
            // SAFETY: `i < n` and the allocation is `n` bytes long.
            unsafe { *p.add(i) = kani::any() };
            i += 1;
        }
        kani::cover(n == 0, "the haystack is empty");
        // SAFETY: the allocation succeeded, is `n` bytes long, is written
        // in full by the two writes above, and outlives every harness that
        // reads it.
        let bytes = unsafe { crate::slice::from_raw_parts(p, n) };
        // SAFETY: the bytes are arbitrary, so this ranges over a superset
        // of the valid UTF-8 strings of that length. Every harness below
        // states what it needs of them at the offset it reads, and a
        // property proved over the superset holds over the valid ones.
        unsafe { crate::str::from_utf8_unchecked(bytes) }
    }

    /// Whether a byte begins a character rather than continuing one.
    /// This is the test `str::is_char_boundary` applies to the byte at an
    /// in-bounds index.
    fn leads_a_character(b: u8) -> bool {
        (b as i8) >= -0x40
    }

    /// The width in bytes of the character a leading byte begins.
    fn encoded_width(b0: u8) -> usize {
        if b0 < 0x80 {
            1
        } else if b0 < 0xE0 {
            2
        } else if b0 < 0xF0 {
            3
        } else {
            4
        }
    }

    /// Whether a character the encoding admits begins at `k` and is `w`
    /// bytes wide, complete inside `bytes`. The second byte's range comes
    /// from the encoding's own table, and the four leading bytes named
    /// separately are the ones that would otherwise admit an overlong
    /// form, a surrogate or a value above the last scalar value.
    fn character_starts_at(bytes: &[u8], k: usize, w: usize) -> bool {
        if k + w > bytes.len() {
            return false;
        }
        let b0 = bytes[k];
        // 0xC0, 0xC1 and anything above 0xF4 begin no character.
        if !(b0 < 0x80 || (b0 >= 0xC2 && b0 <= 0xF4)) {
            return false;
        }
        if encoded_width(b0) != w {
            return false;
        }
        if w >= 2 {
            let b1 = bytes[k + 1];
            let ok = if b0 == 0xE0 {
                b1 >= 0xA0 && b1 <= 0xBF
            } else if b0 == 0xED {
                b1 >= 0x80 && b1 <= 0x9F
            } else if b0 == 0xF0 {
                b1 >= 0x90 && b1 <= 0xBF
            } else if b0 == 0xF4 {
                b1 >= 0x80 && b1 <= 0x8F
            } else {
                !leads_a_character(b1)
            };
            if !ok {
                return false;
            }
        }
        if w >= 3 && leads_a_character(bytes[k + 2]) {
            return false;
        }
        if w >= 4 && leads_a_character(bytes[k + 3]) {
            return false;
        }
        true
    }

    /// One instance of UTF-8 validity, at the single offset `i`: where
    /// `i` is a character boundary of the haystack, a character the
    /// encoding admits begins there, is complete, and is followed either
    /// by the end of the haystack or by another character's first byte.
    ///
    /// The antecedent is `is_char_boundary` rather than a test on the
    /// byte, which matters at index 0, where `is_char_boundary` answers
    /// true without reading anything. Under that antecedent the predicate
    /// holds at every index of every valid UTF-8 string, which is the
    /// property that makes it safe to state at an offset a method
    /// computed: it prunes nothing that the granted hypothesis does not
    /// prune already, and it leaves the offset's own boundary status to
    /// be earned rather than assumed. A form stated without the
    /// antecedent is false inside a character, and assuming it where a
    /// method landed can turn a failing check into a passing one.
    fn utf8_character_at(haystack: &str, i: usize) -> bool {
        let bytes = haystack.as_bytes();
        if !haystack.is_char_boundary(i) || i >= bytes.len() {
            return true;
        }
        let w = encoded_width(bytes[i]);
        character_starts_at(bytes, i, w)
            && (i + w == bytes.len() || leads_a_character(bytes[i + w]))
    }

    /// The same instance for the character a backward step reads: where
    /// both ends of the window `[lo, hi)` are character boundaries, some
    /// character of the haystack ends exactly at `hi`. A character is at
    /// most four bytes wide, so its start is found in four steps and no
    /// quantifier is involved.
    pub(crate) fn utf8_character_ends_at(haystack: &str, lo: usize, hi: usize) -> bool {
        let bytes = haystack.as_bytes();
        if hi > bytes.len() || lo >= hi {
            return true;
        }
        if !haystack.is_char_boundary(lo) || !haystack.is_char_boundary(hi) {
            return true;
        }
        (hi >= 1 && hi - 1 >= lo && character_starts_at(bytes, hi - 1, 1))
            || (hi >= 2 && hi - 2 >= lo && character_starts_at(bytes, hi - 2, 2))
            || (hi >= 3 && hi - 3 >= lo && character_starts_at(bytes, hi - 3, 3))
            || (hi >= 4 && hi - 4 >= lo && character_starts_at(bytes, hi - 4, 4))
    }

    /// The forward instance. Two of its call sites state it at an offset
    /// the method computed rather than at one the caller held, which is
    /// sound for this predicate and for no weaker one: under the
    /// `is_char_boundary` antecedent it holds at every offset of every
    /// valid UTF-8 haystack, so it excludes no valid haystack whichever
    /// offset it is stated at.
    fn assume_character_at(haystack: &str, i: usize) {
        kani::assume(utf8_character_at(haystack, i));
    }

    /// The instance for a character read at the end of a window, which
    /// `utf8_character_ends_at` states over the window rather than at one
    /// offset because the width of that character is what the reader is
    /// looking for.
    fn assume_character_ends_at(haystack: &str, lo: usize, hi: usize) {
        kani::assume(utf8_character_ends_at(haystack, lo, hi));
    }

    /// Stands in for `memchr::memchr` and `memchr::memrchr` where the
    /// haystack length is symbolic. It claims only what the proofs use:
    /// a returned index is inside the slice it was given, or nothing is
    /// returned. It claims neither that the index holds the byte nor that
    /// it is the first or last such index, so every behaviour the real
    /// scan has is one of its behaviours and a proof under it covers the
    /// real call.
    ///
    /// This is weaker than `stub_memchr` and `stub_memrchr`, which model
    /// the first and last occurrence contract exactly. Those two are
    /// written out over the indices a `HAYSTACK_BYTES` byte haystack has,
    /// so a slice longer than that is a failing assertion in them, which
    /// is what the harnesses here would hit. The two ways of standing in
    /// for the scan agree on everything these proofs ask of it.
    fn standin_scan(_x: u8, text: &[u8]) -> Option<usize> {
        if kani::any() {
            let i: usize = kani::any();
            kani::assume(i < text.len());
            Some(i)
        } else {
            None
        }
    }

    /// Criterion 1 for `char::into_searcher` over a haystack whose length
    /// is not bounded. Nothing is assumed about the haystack's bytes: the
    /// invariant's two boundary clauses sit at 0 and at the length, where
    /// `is_char_boundary` answers without reading a byte, so the
    /// constructor establishes `C` over the whole superset.
    #[kani::proof]
    pub fn verify_cs_into_searcher_unbounded() {
        let haystack = unbounded_haystack();
        let needle: char = kani::any();
        kani::cover(haystack.len() > 1000, "the haystack is longer than a thousand bytes");
        kani::cover(needle.len_utf8() == 4, "a four byte needle was given to the constructor");
        let searcher = needle.into_searcher(haystack);
        assert!(type_invariant_cs(&searcher));
        assert!(searcher.finger == 0);
        assert!(searcher.finger_back == haystack.len());
    }

    /// Criteria 2 and 3 for the real `CharSearcher::next` over a haystack
    /// whose length is not bounded. The method decodes the character at
    /// the finger, and core's decoder ends in an unchecked conversion to
    /// a scalar value, so the instance is stated at the finger the method
    /// is entered with. A `Match` is held to the needle's own width,
    /// which is what makes it a match rather than a step.
    #[kani::proof]
    pub fn verify_cs_next_unbounded() {
        let haystack = unbounded_haystack();
        let mut s = any_char_searcher(haystack);
        let entry_finger = s.finger;
        let entry_back = s.finger_back;
        assume_character_at(haystack, entry_finger);
        kani::cover(haystack.len() > 1000, "the haystack is longer than a thousand bytes");
        match s.next() {
            SearchStep::Match(a, b) => {
                assert_valid_range(haystack, a, b);
                assert!(a == entry_finger);
                assert!(a < b);
                assert!(b == s.finger);
                assert!(b <= entry_back);
                assert!(b - a == s.utf8_size());
                kani::cover(true, "next accepted the character as the needle");
            }
            SearchStep::Reject(a, b) => {
                assert_valid_range(haystack, a, b);
                assert!(a == entry_finger);
                assert!(a < b);
                assert!(b == s.finger);
                assert!(b <= entry_back);
                kani::cover(b - a == 4, "next stepped over a four byte character");
                kani::cover(b - a == 1, "next stepped over a one byte character");
            }
            SearchStep::Done => {
                assert!(s.finger == entry_finger);
                kani::cover(true, "next returned Done");
            }
        }
        assert!(s.finger_back == entry_back);
        assert!(type_invariant_cs(&s));
    }

    /// Criteria 2 and 3 for the real `CharSearcher::next_back` over a
    /// haystack whose length is not bounded. The character this method
    /// decodes is the one ending at the back finger, so the instance is
    /// the backward one over the window the method is entered with.
    #[kani::proof]
    pub fn verify_cs_next_back_unbounded() {
        let haystack = unbounded_haystack();
        let mut s = any_char_searcher(haystack);
        let entry_finger = s.finger;
        let entry_back = s.finger_back;
        assume_character_ends_at(haystack, entry_finger, entry_back);
        kani::cover(haystack.len() > 1000, "the haystack is longer than a thousand bytes");
        match s.next_back() {
            SearchStep::Match(a, b) => {
                assert_valid_range(haystack, a, b);
                assert!(b == entry_back);
                assert!(a < b);
                assert!(a == s.finger_back);
                assert!(entry_finger <= a);
                assert!(b - a == s.utf8_size());
                kani::cover(true, "next_back accepted the character as the needle");
            }
            SearchStep::Reject(a, b) => {
                assert_valid_range(haystack, a, b);
                assert!(b == entry_back);
                assert!(a < b);
                assert!(a == s.finger_back);
                assert!(entry_finger <= a);
                kani::cover(b - a == 4, "next_back stepped over a four byte character");
                kani::cover(b - a == 1, "next_back stepped over a one byte character");
            }
            SearchStep::Done => {
                assert!(s.finger_back == entry_back);
                kani::cover(true, "next_back returned Done");
            }
        }
        assert!(s.finger == entry_finger);
        assert!(type_invariant_cs(&s));
    }

    impl<'a> CharSearcher<'a> {
        /// `CharSearcher::next_match`'s loop under an invariant, so that a
        /// proof can abstract it instead of unwinding it once per byte of
        /// the haystack. Every line below the invariant is the shipped
        /// body's, at one more level of indentation, so the two read side
        /// by side.
        ///
        /// The invariant states what the abstraction otherwise loses: the
        /// finger only moves forward from the value the method was entered
        /// with, the two cursors stay ordered and within the haystack, and
        /// the needle width stays inside the range the unchecked index of
        /// `utf8_encoded` relies on. The binding holds the entry finger,
        /// which an invariant cannot reach through `self`.
        fn next_match_contracted(&mut self) -> Option<(usize, usize)> {
            let entry_finger = self.finger;
            #[safety::loop_invariant(entry_finger <= self.finger
                && self.finger <= self.finger_back
                && self.finger_back <= self.haystack.len()
                && self.utf8_size() >= 1
                && self.utf8_size() <= 4)]
            loop {
                // get the haystack after the last character found
                let bytes = self.haystack.as_bytes().get(self.finger..self.finger_back)?;
                // the last byte of the utf8 encoded needle
                // SAFETY: we have an invariant that `utf8_size < 5`
                let last_byte = unsafe { *self.utf8_encoded.get_unchecked(self.utf8_size() - 1) };
                if let Some(index) = memchr::memchr(last_byte, bytes) {
                    // The new finger is the index of the byte we found,
                    // plus one, since we memchr'd for the last byte of the character.
                    //
                    // Note that this doesn't always give us a finger on a UTF8 boundary.
                    // If we *didn't* find our character
                    // we may have indexed to the non-last byte of a 3-byte or 4-byte character.
                    // We can't just skip to the next valid starting byte because a character like
                    // ꁁ (U+A041 YI SYLLABLE PA), utf-8 `EA 81 81` will have us always find
                    // the second byte when searching for the third.
                    //
                    // However, this is totally okay. While we have the invariant that
                    // self.finger is on a UTF8 boundary, this invariant is not relied upon
                    // within this method (it is relied upon in CharSearcher::next()).
                    //
                    // We only exit this method when we reach the end of the string, or if we
                    // find something. When we find something the `finger` will be set
                    // to a UTF8 boundary.
                    self.finger += index + 1;
                    if self.finger >= self.utf8_size() {
                        let found_char = self.finger - self.utf8_size();
                        if let Some(slice) = self.haystack.as_bytes().get(found_char..self.finger) {
                            if slice == &self.utf8_encoded[0..self.utf8_size()] {
                                return Some((found_char, self.finger));
                            }
                        }
                    }
                } else {
                    // found nothing, exit
                    self.finger = self.finger_back;
                    return None;
                }
            }
        }

        /// `CharSearcher::next_match_back`'s loop under an invariant. The
        /// entry binding is the back finger here, and the invariant holds
        /// it as the value that cursor only moves down from. Every line
        /// below the invariant is the shipped body's, at one more level of
        /// indentation, except the slice binding and the returned tuple,
        /// which the extra indentation pushes past the line width.
        fn next_match_back_contracted(&mut self) -> Option<(usize, usize)> {
            let haystack = self.haystack.as_bytes();
            let entry_back = self.finger_back;
            #[safety::loop_invariant(self.finger_back <= entry_back
                && self.finger <= self.finger_back
                && self.finger_back <= haystack.len()
                && self.utf8_size() >= 1
                && self.utf8_size() <= 4)]
            loop {
                // get the haystack up to but not including the last character searched
                let bytes = haystack.get(self.finger..self.finger_back)?;
                // the last byte of the utf8 encoded needle
                // SAFETY: we have an invariant that `utf8_size < 5`
                let last_byte = unsafe { *self.utf8_encoded.get_unchecked(self.utf8_size() - 1) };
                if let Some(index) = memchr::memrchr(last_byte, bytes) {
                    // we searched a slice that was offset by self.finger,
                    // add self.finger to recoup the original index
                    let index = self.finger + index;
                    // memrchr will return the index of the byte we wish to
                    // find. In case of an ASCII character, this is indeed
                    // were we wish our new finger to be ("after" the found
                    // char in the paradigm of reverse iteration). For
                    // multibyte chars we need to skip down by the number of more
                    // bytes they have than ASCII
                    let shift = self.utf8_size() - 1;
                    if index >= shift {
                        let found_char = index - shift;
                        if let Some(slice) =
                            haystack.get(found_char..(found_char + self.utf8_size()))
                        {
                            if slice == &self.utf8_encoded[0..self.utf8_size()] {
                                // move finger to before the character found (i.e., at its start index)
                                self.finger_back = found_char;
                                return Some((
                                    self.finger_back,
                                    self.finger_back + self.utf8_size(),
                                ));
                            }
                        }
                    }
                    // We can't use finger_back = index - size + 1 here. If we found the last char
                    // of a different-sized character (or the middle byte of a different character)
                    // we need to bump the finger_back down to `index`. This similarly makes
                    // `finger_back` have the potential to no longer be on a boundary,
                    // but this is OK since we only exit this function on a boundary
                    // or when the haystack has been searched completely.
                    //
                    // Unlike next_match this does not
                    // have the problem of repeated bytes in utf-8 because
                    // we're searching for the last byte, and we can only have
                    // found the last byte when searching in reverse.
                    self.finger_back = index;
                } else {
                    self.finger_back = self.finger;
                    // found nothing, exit
                    return None;
                }
            }
        }
    }

    /// Criteria 2 and 3 for `CharSearcher::next_match` over a haystack
    /// whose length is not bounded. The loop is abstracted by its
    /// invariant rather than unwound, which the shipped body carries no
    /// attribute for, so the harness runs `next_match_contracted` in its
    /// place. The two scans and the needle comparison are stood in for,
    /// and the haystack's validity is stated at the one offset the proof
    /// reads, the start of the range the method returned.
    #[kani::proof]
    #[kani::stub(CharSearcher::next_match, CharSearcher::next_match_contracted)]
    #[kani::stub(crate::slice::memchr::memchr, standin_scan)]
    #[kani::stub(<[u8] as crate::cmp::PartialEq<[u8]>>::eq, standin_slice_eq)]
    pub fn verify_cs_next_match_unbounded() {
        let haystack = unbounded_haystack();
        let mut s = any_char_searcher(haystack);
        let entry_state = s.clone();
        let entry_finger = s.finger;
        let entry_back = s.finger_back;
        let width = s.utf8_size();
        kani::cover(haystack.len() > 1000, "the haystack is longer than a thousand bytes");
        match s.next_match() {
            Some((a, b)) => {
                assume_character_at(haystack, a);
                assert_valid_range(haystack, a, b);
                assert!(entry_finger <= a);
                assert!(a < b);
                assert!(b == s.finger);
                assert!(b <= entry_back);
                assert!(b - a == width);
                kani::cover(true, "next_match found the needle");
                kani::cover(width == 4, "a four byte needle matched");
                kani::cover(a > 0, "a match was found past the front of the haystack");
            }
            None => {
                assert!(s.finger == entry_back);
                kani::cover(true, "next_match found nothing");
            }
        }
        // The cursor this method does not write, and the rest of the state.
        assert!(s.finger_back == entry_back);
        assert_only_cursors_written(&s, &entry_state);
        assert!(type_invariant_cs(&s));
    }

    /// Criteria 2 and 3 for `CharSearcher::next_reject` over a haystack whose length is not
    /// bounded.
    #[kani::proof]
    pub fn verify_cs_next_reject_unbounded() {
        let haystack = unbounded_haystack();
        let mut s = any_char_searcher(haystack);
        let entry_state = s.clone();
        let entry_finger = s.finger;
        let entry_back = s.finger_back;
        kani::cover(haystack.len() > 1000, "the haystack is longer than a thousand bytes");
        match s.next_reject() {
            Some((a, b)) => {
                assert_valid_range(haystack, a, b);
                assert!(entry_finger <= a);
                assert!(a < b);
                assert!(b == s.finger);
                assert!(b <= entry_back);
                kani::cover(a > entry_finger, "next_reject skipped a match before the reject");
                kani::cover(b - a == 4, "next_reject returned a four byte character");
            }
            None => {
                assert!(s.finger == entry_back);
                kani::cover(true, "next_reject found nothing");
            }
        }
        assert!(s.finger_back == entry_back);
        assert_only_cursors_written(&s, &entry_state);
        assert!(type_invariant_cs(&s));
    }

    /// Criteria 2 and 3 for `CharSearcher::next_reject_back` over a haystack whose length is not
    /// bounded, with every character it passes over being the needle.
    #[kani::proof]
    pub fn verify_cs_next_reject_back_unbounded() {
        let haystack = unbounded_haystack();
        let mut s = any_char_searcher(haystack);
        let entry_state = s.clone();
        let entry_finger = s.finger;
        let entry_back = s.finger_back;
        let needle = s.needle;
        let k: usize = kani::any();
        unsafe { super::step_inv::WITNESS = k };
        kani::cover(haystack.len() > 1000, "the haystack is longer than a thousand bytes");
        let r = s.next_reject_back();
        let end = match r {
            Some((a, b)) => {
                assert_valid_range(haystack, a, b);
                assert!(entry_finger <= a);
                assert!(a < b);
                assert!(a == s.finger_back);
                assert!(b <= entry_back);
                kani::cover(b < entry_back, "next_reject_back skipped a match before the reject");
                b
            }
            None => {
                assert!(s.finger_back == entry_finger);
                entry_finger
            }
        };
        assert!(s.finger == entry_finger);
        assert_only_cursors_written(&s, &entry_state);
        assert!(type_invariant_cs(&s));
        if end <= k && k < entry_back && haystack.is_char_boundary(k) {
            let bytes = haystack.as_bytes();
            let mut enc = [0u8; 4];
            let w = needle.encode_utf8(&mut enc).len();
            assert!(k + w <= entry_back, "a skipped character ends inside the skipped range");
            assert!(bytes[k] == enc[0], "a skipped character is the needle, byte 0");
            assert!(w < 2 || bytes[k + 1] == enc[1], "a skipped character is the needle, byte 1");
            assert!(w < 3 || bytes[k + 2] == enc[2], "a skipped character is the needle, byte 2");
            assert!(w < 4 || bytes[k + 3] == enc[3], "a skipped character is the needle, byte 3");
            kani::cover(r.is_some(), "the witness names a character skipped before a reject");
            kani::cover(r.is_none(), "the witness names a character skipped before the start");
            kani::cover(k + w < entry_back, "the witness is before the entry cursor");
            kani::cover(w == 4, "the skipped needle is four bytes wide");
        }
    }

    /// Every character `CharSearcher::next_reject` passes over, over a haystack whose length is not
    /// bounded, is the needle.
    #[kani::proof]
    pub fn verify_cs_next_reject_first_unbounded() {
        let haystack = unbounded_haystack();
        let mut s = any_char_searcher(haystack);
        let entry_finger = s.finger;
        let entry_back = s.finger_back;
        let needle = s.needle;
        let k: usize = kani::any();
        unsafe { super::step_inv::WITNESS = k };
        kani::cover(haystack.len() > 1000, "the haystack is longer than a thousand bytes");
        let r = s.next_reject();
        let end = match r {
            Some((a, _)) => a,
            None => entry_back,
        };
        if entry_finger <= k && k < end && haystack.is_char_boundary(k) {
            let bytes = haystack.as_bytes();
            let mut enc = [0u8; 4];
            let w = needle.encode_utf8(&mut enc).len();
            assert!(k + w <= end, "a skipped character ends inside the skipped range");
            assert!(bytes[k] == enc[0], "a skipped character is the needle, byte 0");
            assert!(w < 2 || bytes[k + 1] == enc[1], "a skipped character is the needle, byte 1");
            assert!(w < 3 || bytes[k + 2] == enc[2], "a skipped character is the needle, byte 2");
            assert!(w < 4 || bytes[k + 3] == enc[3], "a skipped character is the needle, byte 3");
            kani::cover(r.is_some(), "the witness names a character skipped before a reject");
            kani::cover(r.is_none(), "the witness names a character skipped before the end");
            kani::cover(k > entry_finger, "the witness is past the entry cursor");
            kani::cover(w == 4, "the skipped needle is four bytes wide");
        }
    }

    /// `step_inv::char_ends_ok` holds for every window between two character boundaries.
    #[kani::proof]
    #[kani::unwind(10)]
    pub fn verify_char_ends_ok_every_window() {
        let mut buf = [0u8; 8];
        let hay = symbolic_str(&mut buf);
        let lo: usize = kani::any();
        let hi: usize = kani::any();
        kani::assume(lo < hi && hi <= hay.len());
        kani::assume(hay.is_char_boundary(lo) && hay.is_char_boundary(hi));
        kani::cover(lo > 0 && hay.len() == 8, "a later window of a full haystack");
        assert!(super::step_inv::char_ends_ok(hay.as_bytes(), lo, hi));
    }

    /// Criteria 2 and 3 for `next_reject_back` of one multi character searcher type over a haystack
    /// whose length is not bounded.
    macro_rules! reject_back_unbounded {
        ($hay:ident, $f:ident, { $($setup:tt)* }, $state:expr, |$s:ident| $w:expr, |$c:ident| $acc:expr) => {
            #[kani::proof]
            #[kani::unwind(4)]
            pub fn $f() {
                let $hay = unbounded_haystack();
                $($setup)*
                let mut $s = $state;
                let (front, back) = mces_window($w);
                kani::cover($hay.len() > 1000, "the haystack is longer than a thousand bytes");
                match $s.next_reject_back() {
                    Some((a, b)) => {
                        assert_valid_range($hay, a, b);
                        assert!(b <= back);
                        let $c = step_char($hay, a, b);
                        assert!(!($acc));
                        assert!(mces_window($w) == (front, a));
                        kani::cover(b < back, "next_reject_back skipped a match before the reject");
                        kani::cover(b - a == 4, "next_reject_back returned a four byte character");
                    }
                    None => {
                        assert!(mces_window($w) == (front, front));
                        kani::cover(back > front, "next_reject_back found nothing in a nonempty window");
                    }
                }
                assert!(type_invariant_mces($w));
            }
        };
    }

    reject_back_unbounded!(
        haystack,
        verify_mces_next_reject_back_unbounded,
        {
            let chars: [char; 2] = kani::any();
        },
        any_mces_for(haystack, chars),
        |s| &s,
        |c| chars.contains(&c)
    );
    reject_back_unbounded!(
        haystack,
        verify_ca_next_reject_back_unbounded,
        {
            let chars: [char; 2] = kani::any();
        },
        CharArraySearcher(any_mces_for(haystack, chars)),
        |s| &s.0,
        |c| chars.contains(&c)
    );
    reject_back_unbounded!(
        haystack,
        verify_car_next_reject_back_unbounded,
        {
            let chars: [char; 2] = kani::any();
        },
        CharArrayRefSearcher(any_mces_for(haystack, &chars)),
        |s| &s.0,
        |c| chars.contains(&c)
    );
    reject_back_unbounded!(
        haystack,
        verify_csl_next_reject_back_unbounded,
        {
            let chars: [char; 2] = kani::any();
            let n: usize = kani::any();
            kani::assume(n <= 2);
        },
        CharSliceSearcher(any_mces_for(haystack, &chars[..n])),
        |s| &s.0,
        |c| chars[..n].contains(&c)
    );
    reject_back_unbounded!(
        haystack,
        verify_cp_next_reject_back_unbounded,
        {
            let accept: char = kani::any();
        },
        CharPredicateSearcher(any_mces_for(haystack, move |c: char| c == accept)),
        |s| &s.0,
        |c| c == accept
    );

    /// Criteria 2 and 3 for `next_match_back` of one multi character searcher type over a haystack
    /// whose length is not bounded.
    macro_rules! match_back_unbounded {
        ($hay:ident, $f:ident, { $($setup:tt)* }, $state:expr, |$s:ident| $w:expr, |$c:ident| $acc:expr) => {
            #[kani::proof]
            #[kani::unwind(4)]
            pub fn $f() {
                let $hay = unbounded_haystack();
                $($setup)*
                let mut $s = $state;
                let (front, back) = mces_window($w);
                kani::cover($hay.len() > 1000, "the haystack is longer than a thousand bytes");
                match $s.next_match_back() {
                    Some((a, b)) => {
                        assert_valid_range($hay, a, b);
                        assert!(front <= a && b <= back);
                        let $c = step_char($hay, a, b);
                        assert!($acc);
                        assert!(mces_window($w) == (front, a));
                        kani::cover(b < back, "next_match_back passed a reject before the match");
                        kani::cover(b - a == 4, "next_match_back returned a four byte character");
                    }
                    None => {
                        assert!(mces_window($w) == (front, front));
                        kani::cover(back > front, "next_match_back found nothing in a nonempty window");
                    }
                }
                assert!(type_invariant_mces($w));
            }
        };
    }

    match_back_unbounded!(
        haystack,
        verify_mces_next_match_back_unbounded,
        {
            let chars: [char; 2] = kani::any();
        },
        any_mces_for(haystack, chars),
        |s| &s,
        |c| chars.contains(&c)
    );
    match_back_unbounded!(
        haystack,
        verify_ca_next_match_back_unbounded,
        {
            let chars: [char; 2] = kani::any();
        },
        CharArraySearcher(any_mces_for(haystack, chars)),
        |s| &s.0,
        |c| chars.contains(&c)
    );
    match_back_unbounded!(
        haystack,
        verify_car_next_match_back_unbounded,
        {
            let chars: [char; 2] = kani::any();
        },
        CharArrayRefSearcher(any_mces_for(haystack, &chars)),
        |s| &s.0,
        |c| chars.contains(&c)
    );
    match_back_unbounded!(
        haystack,
        verify_csl_next_match_back_unbounded,
        {
            let chars: [char; 2] = kani::any();
            let n: usize = kani::any();
            kani::assume(n <= 2);
        },
        CharSliceSearcher(any_mces_for(haystack, &chars[..n])),
        |s| &s.0,
        |c| chars[..n].contains(&c)
    );
    match_back_unbounded!(
        haystack,
        verify_cp_next_match_back_unbounded,
        {
            let accept: char = kani::any();
        },
        CharPredicateSearcher(any_mces_for(haystack, move |c: char| c == accept)),
        |s| &s.0,
        |c| c == accept
    );

    /// Criteria 2 and 3 for a backward search method of one multi character searcher type over a
    /// haystack whose length is not bounded, with every character it passes over having the verdict
    /// it does not return.
    macro_rules! back_first_unbounded {
        ($hay:ident, $f:ident, $method:ident, $pa:expr, { $($setup:tt)* }, $state:expr, |$s:ident| $w:expr, |$c:ident| $acc:expr) => {
            #[kani::proof]
            #[kani::unwind(4)]
            pub fn $f() {
                let $hay = unbounded_haystack();
                $($setup)*
                let mut $s = $state;
                let (front, back) = mces_window($w);
                let k: usize = kani::any();
                let ok_k = 0 < k && k <= $hay.len() && $hay.is_char_boundary(k);
                let (acc_k, w_k) = if ok_k {
                    kani::assume(utf8_character_ends_at($hay, 0, k));
                    let $c = match unsafe { $hay.get_unchecked(0..k) }.chars().next_back() {
                        Some(c) => c,
                        None => panic!("a nonempty prefix holds a character"),
                    };
                    (($acc), $c.len_utf8())
                } else {
                    (false, 0)
                };
                unsafe {
                    super::step_inv::WITNESS = k;
                    super::step_inv::WITNESS_ACCEPTED = acc_k;
                    super::step_inv::WITNESS_WIDTH = w_k;
                }
                kani::cover($hay.len() > 1000, "the haystack is longer than a thousand bytes");
                let r = $s.$method();
                let end = match r {
                    Some((a, b)) => {
                        assert_valid_range($hay, a, b);
                        assert!(front <= a && b <= back);
                        let $c = step_char($hay, a, b);
                        assert!(($acc) != $pa, "the returned range has the verdict the method looks for");
                        assert!(mces_window($w) == (front, a));
                        b
                    }
                    None => {
                        assert!(mces_window($w) == (front, front));
                        front
                    }
                };
                assert!(type_invariant_mces($w));
                if end < k && k <= back && $hay.is_char_boundary(k) {
                    assert!(ok_k, "the witness names a boundary inside the haystack");
                    let w = w_k;
                    assert!(end + w <= k, "a character passed over begins inside the window");
                    assert!(acc_k == $pa, "a character passed over has the other verdict");
                    kani::cover(r.is_some(), "the witness names a character passed over before a returned range");
                    kani::cover(r.is_none(), "the witness names a character passed over before None");
                    kani::cover(k < back, "the witness is not the last character of the window");
                    kani::cover(w == 4, "the character passed over is four bytes wide");
                }
            }
        };
    }

    back_first_unbounded!(
        haystack,
        verify_mces_next_match_back_first_unbounded,
        next_match_back,
        false,
        {
            let chars: [char; 2] = kani::any();
        },
        any_mces_for(haystack, chars),
        |s| &s,
        |c| chars.contains(&c)
    );
    back_first_unbounded!(
        haystack,
        verify_cp_next_match_back_first_unbounded,
        next_match_back,
        false,
        {
            let accept: char = kani::any();
        },
        CharPredicateSearcher(any_mces_for(haystack, move |c: char| c == accept)),
        |s| &s.0,
        |c| c == accept
    );
    back_first_unbounded!(
        haystack,
        verify_cp_next_reject_back_first_unbounded,
        next_reject_back,
        true,
        {
            let accept: char = kani::any();
        },
        CharPredicateSearcher(any_mces_for(haystack, move |c: char| c == accept)),
        |s| &s.0,
        |c| c == accept
    );

    /// Criteria 2 and 3 for a forward search method of one multi character searcher type over a
    /// haystack whose length is not bounded, with every character it passes over having the verdict
    /// it does not return.
    macro_rules! fwd_first_unbounded {
        ($hay:ident, $f:ident, $method:ident, $pa:expr, { $($setup:tt)* }, $state:expr, |$s:ident| $w:expr, |$c:ident| $acc:expr) => {
            #[kani::proof]
            #[kani::unwind(4)]
            pub fn $f() {
                let $hay = unbounded_haystack();
                $($setup)*
                let mut $s = $state;
                let (front, back) = mces_window($w);
                let k: usize = kani::any();
                let bytes = $hay.as_bytes();
                let ok_k = k < $hay.len()
                    && (k == 0 || (bytes[k] as i8) >= -0x40)
                    && super::step_inv::char_at_ok(bytes, k);
                let acc_k = if ok_k {
                    let $c = step_char($hay, k, k + super::step_inv::width(bytes[k]));
                    $acc
                } else {
                    false
                };
                unsafe {
                    super::step_inv::WITNESS = k;
                    super::step_inv::WITNESS_ACCEPTED = acc_k;
                }
                kani::cover($hay.len() > 1000, "the haystack is longer than a thousand bytes");
                let r = $s.$method();
                let end = match r {
                    Some((a, b)) => {
                        assert_valid_range($hay, a, b);
                        assert!(front <= a);
                        let $c = step_char($hay, a, b);
                        assert!(($acc) != $pa, "the returned range has the verdict the method looks for");
                        assert!(mces_window($w) == (b, back));
                        kani::cover(a > front, "the method passed over a character before the returned range");
                        kani::cover(b - a == 4, "the method returned a four byte character");
                        a
                    }
                    None => {
                        assert!(mces_window($w) == (back, back));
                        kani::cover(back > front, "the method found nothing in a nonempty window");
                        back
                    }
                };
                assert!(type_invariant_mces($w));
                if front <= k && k < end && (k == 0 || (bytes[k] as i8) >= -0x40) {
                    assert!(ok_k, "the witness names the start of a whole character");
                    assert!(
                        k + super::step_inv::width(bytes[k]) <= end,
                        "a character passed over ends inside the window"
                    );
                    assert!(acc_k == $pa, "a character passed over has the other verdict");
                    kani::cover(r.is_some(), "the witness names a character passed over before a returned range");
                    kani::cover(r.is_none(), "the witness names a character passed over before None");
                    kani::cover(k > front, "the witness is not the first character of the window");
                    kani::cover(bytes[k] >= 0xF0, "the character passed over is four bytes wide");
                }
            }
        };
    }

    fwd_first_unbounded!(
        haystack,
        verify_mces_next_reject_first_unbounded,
        next_reject,
        true,
        {
            let chars: [char; 2] = kani::any();
        },
        any_mces_for(haystack, chars),
        |s| &s,
        |c| chars.contains(&c)
    );
    fwd_first_unbounded!(
        haystack,
        verify_mces_next_match_first_unbounded,
        next_match,
        false,
        {
            let chars: [char; 2] = kani::any();
        },
        any_mces_for(haystack, chars),
        |s| &s,
        |c| chars.contains(&c)
    );
    fwd_first_unbounded!(
        haystack,
        verify_ca_next_reject_first_unbounded,
        next_reject,
        true,
        {
            let chars: [char; 2] = kani::any();
        },
        CharArraySearcher(any_mces_for(haystack, chars)),
        |s| &s.0,
        |c| chars.contains(&c)
    );
    fwd_first_unbounded!(
        haystack,
        verify_ca_next_match_first_unbounded,
        next_match,
        false,
        {
            let chars: [char; 2] = kani::any();
        },
        CharArraySearcher(any_mces_for(haystack, chars)),
        |s| &s.0,
        |c| chars.contains(&c)
    );
    fwd_first_unbounded!(
        haystack,
        verify_car_next_reject_first_unbounded,
        next_reject,
        true,
        {
            let chars: [char; 2] = kani::any();
        },
        CharArrayRefSearcher(any_mces_for(haystack, &chars)),
        |s| &s.0,
        |c| chars.contains(&c)
    );
    fwd_first_unbounded!(
        haystack,
        verify_car_next_match_first_unbounded,
        next_match,
        false,
        {
            let chars: [char; 2] = kani::any();
        },
        CharArrayRefSearcher(any_mces_for(haystack, &chars)),
        |s| &s.0,
        |c| chars.contains(&c)
    );
    fwd_first_unbounded!(
        haystack,
        verify_csl_next_reject_first_unbounded,
        next_reject,
        true,
        {
            let chars: [char; 2] = kani::any();
            let n: usize = kani::any();
            kani::assume(n <= 2);
        },
        CharSliceSearcher(any_mces_for(haystack, &chars[..n])),
        |s| &s.0,
        |c| chars[..n].contains(&c)
    );
    fwd_first_unbounded!(
        haystack,
        verify_csl_next_match_first_unbounded,
        next_match,
        false,
        {
            let chars: [char; 2] = kani::any();
            let n: usize = kani::any();
            kani::assume(n <= 2);
        },
        CharSliceSearcher(any_mces_for(haystack, &chars[..n])),
        |s| &s.0,
        |c| chars[..n].contains(&c)
    );
    fwd_first_unbounded!(
        haystack,
        verify_cp_next_reject_first_unbounded,
        next_reject,
        true,
        {
            let accept: char = kani::any();
        },
        CharPredicateSearcher(any_mces_for(haystack, move |c: char| c == accept)),
        |s| &s.0,
        |c| c == accept
    );
    fwd_first_unbounded!(
        haystack,
        verify_cp_next_match_first_unbounded,
        next_match,
        false,
        {
            let accept: char = kani::any();
        },
        CharPredicateSearcher(any_mces_for(haystack, move |c: char| c == accept)),
        |s| &s.0,
        |c| c == accept
    );

    /// Criteria 2 and 3 for `CharSearcher::next_match_back` over a
    /// haystack whose length is not bounded, as
    /// `verify_cs_next_match_unbounded`.
    #[kani::proof]
    #[kani::stub(CharSearcher::next_match_back, CharSearcher::next_match_back_contracted)]
    #[kani::stub(crate::slice::memchr::memrchr, standin_scan)]
    #[kani::stub(<[u8] as crate::cmp::PartialEq<[u8]>>::eq, standin_slice_eq)]
    pub fn verify_cs_next_match_back_unbounded() {
        let haystack = unbounded_haystack();
        let mut s = any_char_searcher(haystack);
        let entry_state = s.clone();
        let entry_finger = s.finger;
        let entry_back = s.finger_back;
        let width = s.utf8_size();
        kani::cover(haystack.len() > 1000, "the haystack is longer than a thousand bytes");
        match s.next_match_back() {
            Some((a, b)) => {
                assume_character_at(haystack, a);
                assert_valid_range(haystack, a, b);
                assert!(a == s.finger_back);
                assert!(a < b);
                assert!(b - a == width);
                assert!(b <= entry_back);
                assert!(entry_finger <= a);
                kani::cover(true, "next_match_back found the needle");
                kani::cover(width == 4, "a four byte needle matched backwards");
            }
            None => {
                assert!(s.finger_back == entry_finger);
                kani::cover(true, "next_match_back found nothing");
            }
        }
        // The cursor this method does not write, and the rest of the state.
        assert!(s.finger == entry_finger);
        assert_only_cursors_written(&s, &entry_state);
        assert!(type_invariant_cs(&s));
    }

    /// Criterion 1, criteria 2 and 3 for one multi character searcher
    /// type over a haystack whose length is not bounded: its creation and
    /// its two single step methods, which the four wrapper types reach
    /// through the same one line delegations the bounded harnesses drive.
    ///
    /// The call site names the type's name for the messages, the haystack
    /// binding, the statements that build its pattern value, an expression
    /// for an arbitrary `C`-satisfying state, an expression for a freshly
    /// created searcher, the projection from the value a call site holds
    /// to the wrapped `MultiCharEqSearcher`, the predicate the harness
    /// holds a step to, and the three harness names. The names are written
    /// out at every call site, so the verifier reports each harness under
    /// the name it is claimed by.
    macro_rules! unbounded_mces_harnesses {
        (
            searcher: $ty:literal,
            haystack: $hay:ident,
            pattern: { $($setup:tt)* },
            state: $state:expr,
            created: $created:expr,
            wrapped: |$s:ident| $wrapped:expr,
            accepts: |$c:ident| $accepts:expr,
            into_searcher: $f_into:ident,
            next: $f_next:ident,
            next_back: $f_next_back:ident,
        ) => {
            #[doc = concat!(
                "Criterion 1 for `", $ty,
                "::into_searcher` over a haystack whose length is not bounded.",
            )]
            #[kani::proof]
            #[kani::unwind(4)]
            pub fn $f_into() {
                let $hay = unbounded_haystack();
                $($setup)*
                let $s = $created;
                let w = $wrapped;
                assert!(type_invariant_mces(w));
                assert!(mces_window(w) == (0, $hay.len()));
                kani::cover(
                    $hay.len() > 1000,
                    concat!($ty, "::into_searcher took a haystack longer than a thousand bytes"),
                );
            }

            #[doc = concat!(
                "Criteria 2 and 3 for `", $ty,
                "::next` over a haystack whose length is not bounded, and ",
                "the step's own discrimination, per `step_char`.",
            )]
            #[kani::proof]
            #[kani::unwind(4)]
            pub fn $f_next() {
                let $hay = unbounded_haystack();
                $($setup)*
                let mut $s = $state;
                assert!(type_invariant_mces($wrapped));
                let front = mces_window($wrapped).0;
                assume_character_at($hay, front);
                match $s.next() {
                    SearchStep::Match(a, b) => {
                        assert_valid_range($hay, a, b);
                        let $c = step_char($hay, a, b);
                        assert!($accepts);
                        kani::cover(true, concat!($ty, "::next returned Match"));
                        kani::cover(
                            b - a == 4,
                            concat!($ty, "::next matched a four byte character"),
                        );
                        kani::cover(
                            $hay.len() > 1000,
                            concat!($ty, "::next matched in a haystack longer than a thousand bytes"),
                        );
                    }
                    SearchStep::Reject(a, b) => {
                        assert_valid_range($hay, a, b);
                        let $c = step_char($hay, a, b);
                        assert!(!($accepts));
                        kani::cover(true, concat!($ty, "::next returned Reject"));
                        kani::cover(
                            b - a == 4,
                            concat!($ty, "::next stepped over a four byte character"),
                        );
                        kani::cover(
                            $hay.len() > 1000,
                            concat!($ty, "::next stepped in a haystack longer than a thousand bytes"),
                        );
                    }
                    SearchStep::Done => {
                        kani::cover(true, concat!($ty, "::next returned Done"))
                    }
                }
                assert!(type_invariant_mces($wrapped));
            }

            #[doc = concat!(
                "Criteria 2 and 3 for `", $ty,
                "::next_back` over a haystack whose length is not bounded.",
            )]
            #[kani::proof]
            #[kani::unwind(4)]
            pub fn $f_next_back() {
                let $hay = unbounded_haystack();
                $($setup)*
                let mut $s = $state;
                assert!(type_invariant_mces($wrapped));
                let (front, back) = mces_window($wrapped);
                assume_character_ends_at($hay, front, back);
                match $s.next_back() {
                    SearchStep::Match(a, b) | SearchStep::Reject(a, b) => {
                        assert_valid_range($hay, a, b);
                        kani::cover(true, concat!($ty, "::next_back returned Match or Reject"));
                        kani::cover(
                            b - a == 4,
                            concat!($ty, "::next_back stepped over a four byte character"),
                        );
                        kani::cover(
                            $hay.len() > 1000,
                            concat!($ty, "::next_back stepped in a haystack longer than a thousand bytes"),
                        );
                    }
                    SearchStep::Done => {
                        kani::cover(true, concat!($ty, "::next_back returned Done"))
                    }
                }
                assert!(type_invariant_mces($wrapped));
            }
        };
    }

    unbounded_mces_harnesses! {
        searcher: "MultiCharEqSearcher",
        haystack: haystack,
        pattern: { let chars: [char; 2] = kani::any(); },
        state: any_mces_for(haystack, chars),
        created: MultiCharEqPattern(chars).into_searcher(haystack),
        wrapped: |s| &s,
        accepts: |c| chars.contains(&c),
        into_searcher: verify_mces_into_searcher_unbounded,
        next: verify_mces_next_unbounded,
        next_back: verify_mces_next_back_unbounded,
    }

    unbounded_mces_harnesses! {
        searcher: "CharArraySearcher",
        haystack: haystack,
        pattern: { let chars: [char; 2] = kani::any(); },
        state: CharArraySearcher(any_mces_for(haystack, chars)),
        created: chars.into_searcher(haystack),
        wrapped: |s| &s.0,
        accepts: |c| chars.contains(&c),
        into_searcher: verify_ca_into_searcher_unbounded,
        next: verify_ca_next_unbounded,
        next_back: verify_ca_next_back_unbounded,
    }

    unbounded_mces_harnesses! {
        searcher: "CharArrayRefSearcher",
        haystack: haystack,
        pattern: { let chars: [char; 2] = kani::any(); },
        state: CharArrayRefSearcher(any_mces_for(haystack, &chars)),
        created: (&chars).into_searcher(haystack),
        wrapped: |s| &s.0,
        accepts: |c| chars.contains(&c),
        into_searcher: verify_car_into_searcher_unbounded,
        next: verify_car_next_unbounded,
        next_back: verify_car_next_back_unbounded,
    }

    unbounded_mces_harnesses! {
        searcher: "CharSliceSearcher",
        haystack: haystack,
        pattern: {
            let chars: [char; 2] = kani::any();
            let n: usize = kani::any();
            kani::assume(n <= 2);
        },
        state: CharSliceSearcher(any_mces_for(haystack, &chars[..n])),
        created: (&chars[..n]).into_searcher(haystack),
        wrapped: |s| &s.0,
        accepts: |c| chars[..n].contains(&c),
        into_searcher: verify_csl_into_searcher_unbounded,
        next: verify_csl_next_unbounded,
        next_back: verify_csl_next_back_unbounded,
    }

    unbounded_mces_harnesses! {
        searcher: "CharPredicateSearcher",
        haystack: haystack,
        pattern: { let accept: char = kani::any(); },
        state: CharPredicateSearcher(any_mces_for(haystack, move |c: char| c == accept)),
        created: (move |c: char| c == accept).into_searcher(haystack),
        wrapped: |s| &s.0,
        accepts: |c| c == accept,
        into_searcher: verify_cp_into_searcher_unbounded,
        next: verify_cp_next_unbounded,
        next_back: verify_cp_next_back_unbounded,
    }
}

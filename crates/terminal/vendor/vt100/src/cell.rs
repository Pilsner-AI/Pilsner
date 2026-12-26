use alloc::boxed::Box;
use crate::grapheme::Cluster;

const IS_WIDE: u8 = 0b1000_0000;
const IS_WIDE_CONTINUATION: u8 = 0b0100_0000;
const LEN_BITS: u8 = 0b0011_1111;
const CONTENT_BYTES: usize = LEN_BITS as usize;

// Preserve the compact grid for ordinary text; long joined clusters (e.g.
// family emoji) need more space. Bound even a stream of combining marks.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Text {
    Inline([u8; 14]),
    Extended(Box<[u8; CONTENT_BYTES]>),
}

impl Text {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Inline(v) => v,
            Self::Extended(v) => v.as_slice(),
        }
    }

    fn room(&mut self, end: usize) -> &mut [u8] {
        if let Self::Inline(old) = self
            && end > old.len()
        {
            let mut storage = Box::new([0; CONTENT_BYTES]);
            storage[..old.len()].copy_from_slice(old);
            *self = Self::Extended(storage);
        }
        match self {
            Self::Inline(v) => v,
            Self::Extended(v) => v.as_mut_slice(),
        }
    }
}

/// Represents a single terminal cell.
#[derive(Clone, Debug, Eq)]
pub struct Cell {
    contents: Text,
    len: u8,
    attrs: crate::attrs::Attrs,
}
const _: () = assert!(core::mem::size_of::<Cell>() <= 32);

impl PartialEq<Self> for Cell {
    fn eq(&self, other: &Self) -> bool {
        if self.len != other.len {
            return false;
        }
        if self.attrs != other.attrs {
            return false;
        }
        let len = self.len();
        self.contents.bytes()[..len] == other.contents.bytes()[..len]
    }
}

impl Cell {
    pub(crate) const DEFAULT: Self = Self::new();

    pub(crate) const fn new() -> Self {
        Self {
            contents: Text::Inline([0; 14]),
            len: 0,
            attrs: crate::attrs::Attrs::new(),
        }
    }

    fn len(&self) -> usize {
        usize::from(self.len & LEN_BITS)
    }

    pub(crate) fn set(&mut self, c: char, a: crate::attrs::Attrs) {
        self.clear(a);
        self.append(c, Cluster::default().next(c).width());
    }

    pub(crate) fn append(&mut self, c: char, width: u8) {
        let start = self.len();
        let end = start + c.len_utf8();
        if end > CONTENT_BYTES {
            return;
        }
        c.encode_utf8(&mut self.contents.room(end)[start..]);
        self.len = u8::try_from(end).unwrap();
        self.set_wide(width == 2);
    }

    pub(crate) fn clear(&mut self, attrs: crate::attrs::Attrs) {
        self.len = 0;
        self.contents = Text::Inline([0; 14]);
        self.attrs = attrs;
    }

    /// Returns the text contents of the cell.
    ///
    /// A joined grapheme can contain multiple visible Unicode scalars.
    // Since contents has been constructed by appending chars encoded as UTF-8 it will be valid UTF-8
    #[allow(clippy::missing_panics_doc)]
    #[must_use]
    pub fn contents(&self) -> &str {
        core::str::from_utf8(&self.contents.bytes()[..self.len()]).unwrap()
    }

    /// Returns whether the cell contains any text data.
    #[must_use]
    pub fn has_contents(&self) -> bool {
        self.len() > 0
    }

    /// Returns whether the text data in the cell represents a wide character.
    #[must_use]
    pub fn is_wide(&self) -> bool {
        self.len & IS_WIDE != 0
    }

    /// Returns whether the cell contains the second half of a wide character
    /// (in other words, whether the previous cell in the row contains a wide
    /// character)
    #[must_use]
    pub fn is_wide_continuation(&self) -> bool {
        self.len & IS_WIDE_CONTINUATION != 0
    }

    fn set_wide(&mut self, wide: bool) {
        if wide {
            self.len |= IS_WIDE;
        } else {
            self.len &= !IS_WIDE;
        }
    }

    pub(crate) fn set_wide_continuation(&mut self, wide: bool) {
        if wide {
            self.len |= IS_WIDE_CONTINUATION;
        } else {
            self.len &= !IS_WIDE_CONTINUATION;
        }
    }

    pub(crate) fn attrs(&self) -> &crate::attrs::Attrs {
        &self.attrs
    }

    /// Returns the foreground color of the cell.
    #[must_use]
    pub fn fgcolor(&self) -> crate::Color {
        self.attrs.fgcolor
    }

    /// Returns the background color of the cell.
    #[must_use]
    pub fn bgcolor(&self) -> crate::Color {
        self.attrs.bgcolor
    }

    /// Returns whether the cell should be rendered with the bold text
    /// attribute.
    #[must_use]
    pub fn bold(&self) -> bool {
        self.attrs.bold()
    }

    /// Returns whether the cell should be rendered with the dim text
    /// attribute.
    #[must_use]
    pub fn dim(&self) -> bool {
        self.attrs.dim()
    }

    /// Returns whether the cell should be rendered with the italic text
    /// attribute.
    #[must_use]
    pub fn italic(&self) -> bool {
        self.attrs.italic()
    }

    /// Returns whether the cell should be rendered with the underlined text
    /// attribute.
    #[must_use]
    pub fn underline(&self) -> bool {
        self.attrs.underline()
    }

    /// Returns whether the cell should be rendered with the inverse text
    /// attribute.
    #[must_use]
    pub fn inverse(&self) -> bool {
        self.attrs.inverse()
    }
}

//! What LabTether's own agent and app say to each other beyond plain VNC. Each is an encoding
//! that a viewer offers and that other screen servers leave out, as VNC wants it.

/// The clipboard holds any text, as UTF-8, and not only Latin-1. The server answers with an
/// empty part of an update, and from then on it counts in both directions.
pub(crate) const ANY_TEXT: i32 = 0x4c54_0001;
/// The kind of pointer, as the `x` of an empty part.
pub(crate) const POINTER_KIND: i32 = 0x4c54_0002;

/// What the pointer on the device looks like.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PointerKind {
    #[default]
    Arrow,
    Text,
    Hand,
    Cross,
    Grab,
    Grabbing,
    ResizeAcross,
    ResizeDown,
    /// From the upper left to the lower right.
    ResizeFalling,
    /// From the lower left to the upper right.
    ResizeRising,
    NotAllowed,
}

impl PointerKind {
    const ALL: [Self; 11] = [
        Self::Arrow,
        Self::Text,
        Self::Hand,
        Self::Cross,
        Self::Grab,
        Self::Grabbing,
        Self::ResizeAcross,
        Self::ResizeDown,
        Self::ResizeFalling,
        Self::ResizeRising,
        Self::NotAllowed,
    ];

    pub(crate) const fn number(self) -> u16 {
        self as u16
    }

    /// An arrow for a kind that this version does not know.
    pub(crate) fn of(number: u32) -> Self {
        let known = Self::ALL.get(number as usize);
        known.copied().unwrap_or_default()
    }
}

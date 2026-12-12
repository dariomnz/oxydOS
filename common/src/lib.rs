#![no_std]

//! Definitions shared by the kernel and user programs.

/// Syscall numbers, passed to the kernel in RAX.
///
/// Keep the discriminants stable: they are part of the user/kernel ABI.
#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syscall {
    Write = 1,
    Exit = 2,
    Read = 3,
    Exec = 4,
    Open = 5,
    Close = 6,
    List = 7,
    Wait = 8,
    Sleep = 9,
}

impl Syscall {
    /// The raw number the kernel receives in RAX.
    pub const fn number(self) -> usize {
        self as usize
    }
}

impl TryFrom<usize> for Syscall {
    type Error = ();

    fn try_from(number: usize) -> Result<Self, Self::Error> {
        match number {
            1 => Ok(Self::Write),
            2 => Ok(Self::Exit),
            3 => Ok(Self::Read),
            4 => Ok(Self::Exec),
            5 => Ok(Self::Open),
            6 => Ok(Self::Close),
            7 => Ok(Self::List),
            8 => Ok(Self::Wait),
            9 => Ok(Self::Sleep),
            _ => Err(()),
        }
    }
}

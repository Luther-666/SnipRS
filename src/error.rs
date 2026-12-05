use std::fmt;

/// Unified application error type.
/// Fallible operations return `SnipResult<T>` rather than panicking.
#[derive(Debug)]
pub enum SnipError {
    Win32(&'static str, u32),
    WinRt(&'static str, String),
    Io(std::io::Error),
    Encode(String),
    Decode(String),
    InvalidArg(String),
    EmptyCapture,
    Cancelled,
}

pub type SnipResult<T> = Result<T, SnipError>;

impl fmt::Display for SnipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Win32(ctx, code) => write!(f, "Win32 error in {ctx} (code 0x{code:08x})"),
            Self::WinRt(ctx, msg) => write!(f, "WinRT error in {ctx}: {msg}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::Encode(msg) => write!(f, "Image encode error: {msg}"),
            Self::Decode(msg) => write!(f, "Image decode error: {msg}"),
            Self::InvalidArg(msg) => write!(f, "Invalid argument: {msg}"),
            Self::EmptyCapture => write!(f, "Selection area is empty"),
            Self::Cancelled => write!(f, "Operation cancelled"),
        }
    }
}

impl std::error::Error for SnipError {}

impl From<std::io::Error> for SnipError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<windows::core::Error> for SnipError {
    fn from(value: windows::core::Error) -> Self {
        Self::WinRt("windows", value.to_string())
    }
}

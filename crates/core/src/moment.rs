//! Something worth keeping that a game told about.

#[derive(Clone, Debug, PartialEq)]
pub struct Moment {
    pub text: String,
    /// When it began, in seconds before now.
    pub began: f64,
    pub before: u32,
    pub after: u32,
    /// Only a marker otherwise.
    pub save: bool,
}

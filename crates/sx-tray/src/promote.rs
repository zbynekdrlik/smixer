//! Windows 11 hides a new icon behind an arrow. It keeps the choice for every
//! program file, and each version of ours is a file of its own, so the icon
//! would be gone after every update.

/// An icon Windows knows of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icon {
    /// The name of its settings.
    pub key: String,
    /// The program it belongs to.
    pub program: String,
    /// Whether it is always shown; nothing as long as nobody chose.
    pub shown: Option<u32>,
}

/// The settings of the icons of `program` that are to be shown and were never
/// asked about. Who hides the icon by hand has it hidden.
pub fn hidden<'a>(icons: &'a [Icon], program: &str) -> impl Iterator<Item = &'a str> {
    let ours = move |icon: &&Icon| icon.program.eq_ignore_ascii_case(program);
    let asked = |icon: &&Icon| icon.shown.is_none();
    let icons: Vec<_> = icons.iter().filter(ours).filter(asked).collect();
    icons.into_iter().map(|icon| icon.key.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_new_icon_is_brought_out() {
        let icon = |key: &str, program: &str, shown| Icon {
            key: key.into(),
            program: program.into(),
            shown,
        };
        let icons = [
            icon("1", r"C:\smixer\2\smixer-tray.exe", None),
            icon("2", r"c:\SMIXER\2\smixer-tray.exe", None),
            icon("3", r"C:\smixer\2\smixer-tray.exe", Some(0)),
            icon("4", r"C:\smixer\2\smixer-tray.exe", Some(1)),
            icon("5", r"C:\smixer\1\smixer-tray.exe", None),
        ];
        let found: Vec<_> = hidden(&icons, r"C:\smixer\2\smixer-tray.exe").collect();
        assert_eq!(found, ["1", "2"]);
    }
}

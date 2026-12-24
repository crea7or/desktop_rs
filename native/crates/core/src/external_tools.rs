use std::{path::PathBuf, sync::Arc};

/// Stands for the folder or file to open in a program's arguments, as in Desktop.
pub const TARGET_PATH: &str = "%TARGET_PATH%";

/// An editor or shell, and how to start it. [`TARGET_PATH`] in `arguments` becomes the path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalTool {
    /// Empty for a program the user configured by path.
    pub name: String,
    pub program: PathBuf,
    pub arguments: Vec<String>,
}

/// The editors and shells found on this computer, in the order Options lists them.
#[derive(Clone, Debug, Default)]
pub struct InstalledTools {
    pub editors: Vec<ExternalTool>,
    pub shells: Vec<ExternalTool>,
}

/// Looks for installed programs, which reads the registry and the disk.
pub type FindTools = Arc<dyn Fn() -> InstalledTools + Send + Sync>;

/// Splits typed arguments at spaces outside quotes; `None` when a quote isn't closed.
pub fn split_arguments(text: &str) -> Option<Vec<String>> {
    let mut arguments = Vec::new();
    let mut current: Option<String> = None;
    let mut quote = None;
    for character in text.chars() {
        match quote {
            Some(open) if character == open => quote = None,
            Some(_) => current.get_or_insert_default().push(character),
            None if matches!(character, '"' | '\'') => {
                quote = Some(character);
                current.get_or_insert_default();
            }
            None if character.is_whitespace() => arguments.extend(current.take()),
            None => current.get_or_insert_default().push(character),
        }
    }
    arguments.extend(current);
    quote.is_none().then_some(arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_split_outside_quotes() {
        let split = |text| split_arguments(text).unwrap();
        assert_eq!(split(TARGET_PATH), [TARGET_PATH]);
        assert_eq!(
            split(r#" -n  "%TARGET_PATH%" --title='my repo' "" "#),
            ["-n", TARGET_PATH, "--title=my repo", ""]
        );
        assert!(split("  ").is_empty());
        assert_eq!(split_arguments("\"open"), None);
    }
}

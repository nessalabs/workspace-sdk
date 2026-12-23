//! Variables as a file a shell can read, for an image that sets them itself.
use std::fmt::Write;

/// One `export NAME='value'` line for each variable. A value may hold line
/// breaks and quotes, and is never expanded by the shell that reads it.
pub(super) fn exports<'a>(variables: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut text = String::new();
    for (name, value) in variables {
        let quoted = value.replace('\'', r"'\''");
        // Writing to a string does not fail.
        let _ = writeln!(text, "export {name}='{quoted}'");
    }
    text
}

/// What a shell that reads `text` sets, for the stand-ins of a cloud.
#[cfg(test)]
pub(super) fn read_by_a_shell(text: &str) -> std::collections::BTreeMap<String, String> {
    let script = format!("{text}\nenv -0");
    let output = std::process::Command::new("sh")
        .args(["-c", &script])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .split('\0')
        .filter_map(|line| line.split_once('='))
        .filter(|(name, _)| !matches!(*name, "PATH" | "PWD" | "SHLVL" | "_" | "OLDPWD"))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shell_reads_back_every_value() {
        let odd = "a 'b' \"c\" $(d) `e` \\ \n f''";
        let variables = [("EMPTY", ""), ("ODD", odd), ("QUOTE", "'")];
        let read = read_by_a_shell(&exports(variables));
        let expected = variables.map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(read, expected.into());
    }
}

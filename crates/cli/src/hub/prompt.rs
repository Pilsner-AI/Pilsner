use anyhow::{Result, ensure};
use std::io::{self, BufRead, Read, Write};

#[derive(Debug)]
pub(super) struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cancelled. Nothing was started.")
    }
}
impl std::error::Error for Cancelled {}

pub(super) fn ask(prompt: &str) -> Result<String> {
    print!("{prompt}: ");
    io::stdout().flush()?;
    let mut line = String::new();
    let count = io::stdin().lock().take(1025).read_line(&mut line)?;
    ensure!(count <= 1024, "Input is too long");
    if count == 0 || line.trim().eq_ignore_ascii_case("q") {
        return Err(Cancelled.into());
    }
    Ok(line.trim().to_owned())
}

pub(super) fn choose<'a, T>(
    items: &'a [T],
    name: &str,
    label: impl Fn(&T) -> String,
) -> Result<&'a T> {
    ensure!(!items.is_empty(), "No {name} choices are available");
    for (index, item) in items.iter().enumerate() {
        println!("  {}. {}", index + 1, label(item));
    }
    loop {
        if let Ok(index) = ask(name)?.parse::<usize>()
            && let Some(item) = index.checked_sub(1).and_then(|i| items.get(i))
        {
            return Ok(item);
        }
        println!("Enter a number from 1 to {}, or q to cancel.", items.len());
    }
}

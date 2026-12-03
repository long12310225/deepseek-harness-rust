//! Parsing of `git diff-tree --r -M -z --numstat` output.
//!
//! Ports `numstat.ts`.

/// One `--numstat` record; paths are slash-separated and relative to the
/// repository root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumstatEntry {
    /// New path.
    pub path: String,
    /// Previous path of a rename.
    pub old_path: Option<String>,
    /// Lines added.
    pub added: i64,
    /// Lines deleted.
    pub deleted: i64,
    /// Whether git reported the file as binary.
    pub binary: bool,
}

/// Malformed numstat output, which indicates truncation or corruption.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NumstatError {
    /// The output did not end with a NUL.
    #[error("numstat output is not NUL-terminated")]
    Unterminated,
    /// A record lacked its two tab separators.
    #[error("malformed numstat record: {0}")]
    Record(String),
    /// A rename record lacked its old or new path.
    #[error("malformed numstat rename record")]
    Rename,
    /// A numeric field was not a line count.
    #[error("malformed numstat record: {0}")]
    Count(String),
}

/// Parse NUL-terminated numstat records.
///
/// # Errors
///
/// [`NumstatError`] when the output is unterminated or a record is malformed.
pub fn parse_numstat(output: &str) -> Result<Vec<NumstatEntry>, NumstatError> {
    if output.is_empty() {
        return Ok(Vec::new());
    }
    let mut queue: Vec<&str> = output.split('\0').collect();
    if queue.last() != Some(&"") {
        return Err(NumstatError::Unterminated);
    }
    queue.pop();
    let mut entries = Vec::new();
    let mut index = 0;
    while index < queue.len() {
        let record = queue[index];
        index += 1;
        let Some(first) = record.find('\t') else {
            return Err(NumstatError::Record(record.to_owned()));
        };
        let Some(second) = record[first + 1..].find('\t').map(|at| at + first + 1) else {
            return Err(NumstatError::Record(record.to_owned()));
        };
        let added = &record[..first];
        let deleted = &record[first + 1..second];
        let path = &record[second + 1..];
        let (target, old_path) = if path.is_empty() {
            if index + 1 >= queue.len() {
                return Err(NumstatError::Rename);
            }
            let old = queue[index];
            let renamed = queue[index + 1];
            index += 2;
            (renamed.to_owned(), Some(old.to_owned()))
        } else {
            (path.to_owned(), None)
        };
        let binary = added == "-";
        entries.push(NumstatEntry {
            path: target,
            old_path,
            added: if binary { 0 } else { count(added, record)? },
            deleted: if binary { 0 } else { count(deleted, record)? },
            binary,
        });
    }
    Ok(entries)
}

fn count(value: &str, record: &str) -> Result<i64, NumstatError> {
    value
        .parse()
        .map_err(|_| NumstatError::Count(record.to_owned()))
}

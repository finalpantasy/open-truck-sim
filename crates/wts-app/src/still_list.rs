//! The `--still-list` file of `ots play` (teaser.rs): many stills in one run, each with its own truck
//! stand, camera and output file. `just shots-batch` (crates/wts-shots) writes it from the requests
//! under `run/shot-requests/`.
//!
//! One picture a line; blank lines and lines starting with `#` are skipped:
//!
//! ```text
//! stand=-95851.8,12555.4,lane cam=14,30,3,50 out=A:/dev/world-truck-sim/run/x/front.png
//! stand=-95851.8,23.3,12555.4,90 cam-abs=-95840,30,12540,200,10,55 out=run/x/sky.png
//! ```
//!
//! `stand` takes what `--stand` takes, `cam` what `--cam` takes (or `seat`), `cam-abs` what
//! `--cam-abs` takes. `out` is the rest of the line, so a path may hold spaces.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// One line of the list, its values as written.
#[derive(Debug, PartialEq)]
pub(super) struct Line {
    pub(super) stand: String,
    /// True for `cam-abs`.
    pub(super) abs: bool,
    pub(super) cam: String,
    pub(super) out: PathBuf,
}

pub(super) fn read(file: &Path) -> Result<Vec<Line>> {
    let text = std::fs::read_to_string(file).with_context(|| file.display().to_string())?;
    parse(&text).with_context(|| file.display().to_string())
}

pub(super) fn parse(text: &str) -> Result<Vec<Line>> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate().map(|(n, l)| (n + 1, l.trim())) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (head, path) = line
            .split_once(" out=")
            .with_context(|| format!("line {n}: no out=PATH"))?;
        let (mut stand, mut cam) = (None, None);
        for word in head.split_whitespace() {
            match word.split_once('=') {
                Some(("stand", v)) => stand = Some(v.to_string()),
                Some(("cam", v)) => cam = Some((false, v.to_string())),
                Some(("cam-abs", v)) => cam = Some((true, v.to_string())),
                _ => bail!("line {n}: unknown word {word} (stand=, cam=, cam-abs=, out=)"),
            }
        }
        let (stand, (abs, cam)) = (
            stand.with_context(|| format!("line {n}: no stand="))?,
            cam.with_context(|| format!("line {n}: no cam= or cam-abs="))?,
        );
        out.push(Line {
            stand,
            abs,
            cam,
            out: PathBuf::from(path.trim()),
        });
    }
    if out.is_empty() {
        bail!("no pictures in the list");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        let l = parse("# two\nstand=1,2,lane cam=14,30,3,50 out=run/a b.png\n\nstand=1,5,2,90 cam-abs=1,2,3,4,5,6 out=c.png\n").unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(
            l[0],
            Line {
                stand: "1,2,lane".into(),
                abs: false,
                cam: "14,30,3,50".into(),
                out: "run/a b.png".into()
            }
        );
        assert!(l[1].abs);
        assert!(parse("stand=1,2,3 out=x.png").is_err());
        assert!(parse("cam=seat out=x.png").is_err());
        assert!(parse("# nothing").is_err());
    }
}

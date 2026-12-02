//! Text forms shared by the UI and importers/exporters, e.g. predecessor lists like
//! `2, 5SS+1d; 7FF-2`, where numbers are 1-based task row IDs.

use crate::model::LinkKind;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PredecessorParseError {
    #[error("expected a task number in '{0}'")]
    BadRow(String),
    #[error("cannot read the lag in '{0}'")]
    BadLag(String),
}

/// `3FS+2d` style text for one predecessor (`id` is the 1-based row number).
/// The type is omitted for a plain finish-to-start link without lag.
pub fn format_predecessor(id: usize, kind: LinkKind, lag: i32) -> String {
    let mut s = id.to_string();
    if kind != LinkKind::FinishToStart || lag != 0 {
        s.push_str(kind.code());
    }
    if lag != 0 {
        s.push_str(&format!("{lag:+}d"));
    }
    s
}

/// Parses a predecessor list. Returns (row id, kind, lag in working days).
pub fn parse_predecessors(s: &str) -> Result<Vec<(usize, LinkKind, i32)>, PredecessorParseError> {
    let mut out = Vec::new();
    for tok in s.split([',', ';']).map(str::trim).filter(|t| !t.is_empty()) {
        let up = tok.to_uppercase().replace(' ', "");
        let digits: String = up.chars().take_while(|c| c.is_ascii_digit()).collect();
        let id: usize = digits
            .parse()
            .map_err(|_| PredecessorParseError::BadRow(tok.to_string()))?;
        let mut rest = &up[digits.len()..];
        let mut kind = LinkKind::FinishToStart;
        if let Some(k) = rest.get(..2).and_then(LinkKind::from_code) {
            kind = k;
            rest = &rest[2..];
        }
        let lag = if rest.is_empty() {
            0
        } else {
            let num = rest
                .trim_end_matches("DAYS")
                .trim_end_matches("DAY")
                .trim_end_matches('D')
                .trim_start_matches('+');
            num.parse::<i32>()
                .map_err(|_| PredecessorParseError::BadLag(tok.to_string()))?
        };
        out.push((id, kind, lag));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let parsed = parse_predecessors("2, 5ss+1d; 7FF-2, 9 SF +3 days").unwrap();
        assert_eq!(
            parsed,
            vec![
                (2, LinkKind::FinishToStart, 0),
                (5, LinkKind::StartToStart, 1),
                (7, LinkKind::FinishToFinish, -2),
                (9, LinkKind::StartToFinish, 3),
            ]
        );
        assert_eq!(format_predecessor(5, LinkKind::StartToStart, 1), "5SS+1d");
        assert_eq!(format_predecessor(2, LinkKind::FinishToStart, 0), "2");
        assert_eq!(format_predecessor(2, LinkKind::FinishToStart, 3), "2FS+3d");
        assert!(parse_predecessors("abc").is_err());
        assert!(parse_predecessors("3FSx").is_err());
        assert!(parse_predecessors("").unwrap().is_empty());
    }
}

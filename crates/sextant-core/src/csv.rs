//! CSV export.

/// One CSV field: quoted when it holds a comma, a quote or a line break, and with text a
/// spreadsheet would run as a formula made plain.
pub fn csv_field(s: &str) -> String {
    // Names and items come from other players. A field starting with =, +, -, @, a tab or a
    // carriage return would be run as a formula by spreadsheet programs.
    let risky = s.starts_with(['=', '+', '-', '@', '\t', '\r']) && s.parse::<f64>().is_err();
    let s = if risky { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

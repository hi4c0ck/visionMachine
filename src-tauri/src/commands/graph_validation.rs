//! Pure, unit-tested structural validator for an ffmpeg `-filter_complex`
//! string, calibrated against the bundled ffmpeg binary (probed, not guessed).
//!
//! Why this module is architectural, not incidental: for most of this
//! project the whole "No such filter: ''" / "Result too large" bug class was
//! only caught when the *live* Compose actually hit ffmpeg. That is the wrong
//! failure model for pluggable audio blocks (Piper, RVC, extra DSP stages,
//! xfade): every new block that appends to the graph must be guarded *before*
//! ffmpeg runs. This validator is that guard. It is pure and dependency-free,
//! so it is trivially unit-testable and can gate any graph builder, wherever
//! that builder lives (today inline in `final_cut.rs`, tomorrow in a module).
//!
//! The ffmpeg rules encoded here (all verified by dry-running the real binary):
//!   * **A part must contain at least one filter.** `[in][out]` with nothing
//!     between is an *empty filter* → `No such filter: ''`. (So the
//!     `[mix][aout]` "wire" shortcut in the no-bus case is **invalid** — a
//!     real historical bug this module's tests now pin.)
//!   * **No `,,`** (an empty filter element between two real filters).
//!   * **No trailing comma before a part's closing label** (`...adelay=..,[a1]`
//!     is an empty filter after the last comma).
//!   * **Label balance:** every consumed non-input label must be produced by
//!     some part; `[aout]` is the mapped output (exempt); `[N:a]`/`[N:v]` are
//!     `-i` source pads (exempt).

/// Validate a `-filter_complex` string. Returns one concrete issue per
/// violated invariant; an empty vec means the graph is structurally sound.
pub fn validate_filter_complex(filter: &str) -> Vec<String> {
    let mut issues: Vec<String> = Vec::new();

    // Global: any `,,` anywhere is an empty filter element.
    if filter.contains(",,") {
        issues.push(
            "empty filter element: a double comma (',,') is present"
                .to_string(),
        );
    }

    let parts: Vec<&str> = filter
        .split(';')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();

    // Per-part: peel the leading/trailing label runs; the residue is the filter
    // chain, which must be non-empty and free of dangling/empty commas.
    for (i, part) in parts.iter().enumerate() {
        let (lead, trail) = split_labels(part);
        let mid = mid_chain(part, &lead, &trail);
        let chain = mid.trim();
        if chain.is_empty() {
            issues.push(format!(
                "part[{i}] has no filter (label-to-label wire is not a valid filtergraph part): {part}"
            ));
            continue;
        }
        if chain.starts_with(',') {
            issues.push(format!(
                "part[{i}] chain starts with a dangling comma (missing filter after a label): {part}"
            ));
        }
        if chain.ends_with(',') {
            issues.push(format!(
                "part[{i}] chain ends with a dangling comma (empty filter before the closing label): {part}"
            ));
        }
        for seg in chain.split(',') {
            if seg.trim().is_empty() && !chain.ends_with(',') {
                issues.push(format!(
                    "part[{i}] has an empty filter element (empty between two commas): {part}"
                ));
                break;
            }
        }
    }

    // Global label balance.
    let mut produced: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut consumed: std::collections::HashSet<String> = std::collections::HashSet::new();
    for part in &parts {
        let (lead, trail) = split_labels(part);
        consumed.extend(lead);
        produced.extend(trail);
    }
    for c in &consumed {
        if c == "aout" {
            continue; // mapped output, consumed by the -map argument, not the graph
        }
        if is_input_pad(c) {
            continue; // an ffmpeg -i source pad ([N:a]/[N:v]), external to the graph
        }
        if !produced.contains(c) {
            issues.push(format!(
                "label [{c}] is consumed as a source but never produced (dead reference)"
            ));
        }
    }

    issues
}

/// True when the graph passes all invariants.
#[allow(dead_code)] // public API for callers; used by the tests + future block gates
pub fn is_valid_filter_complex(filter: &str) -> bool {
    validate_filter_complex(filter).is_empty()
}

/// Return the leading and trailing `[label]` runs of a part. In this project's
/// graph style, consumed (input) labels sit only at a chain's start and
/// produced (output) labels only at its end; `asplit=K` produces a whole
/// trailing run. Everything between the two runs is the filter chain.
fn split_labels(part: &str) -> (Vec<String>, Vec<String>) {
    let s = part.trim();
    // leading run
    let mut lead: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < s.len() && s.as_bytes().get(i) == Some(&b'[') {
        if let Some(close_rel) = s[i..].find(']') {
            let name = &s[i + 1..i + close_rel];
            if name.is_empty() {
                break;
            }
            lead.push(name.to_string());
            i += close_rel + 1;
        } else {
            break;
        }
    }
    // trailing run
    let mut trail: Vec<String> = Vec::new();
    let mut j = s.len();
    while j > 0 && s.as_bytes().get(j - 1) == Some(&b']') {
        if let Some(open) = s[..j].rfind('[') {
            let name = &s[open + 1..j - 1];
            if name.is_empty() {
                break;
            }
            trail.push(name.to_string());
            j = open;
        } else {
            break;
        }
    }
    (lead, trail)
}

/// The filter chain of a part: the substring between its leading and trailing
/// label runs.
fn mid_chain<'a>(part: &'a str, lead: &[String], trail: &[String]) -> &'a str {
    let s = part.trim();
    let lead_len: usize = lead.iter().map(|n| n.len() + 2).sum(); // [name]
    let trail_len: usize = trail.iter().map(|n| n.len() + 2).sum();
    let start = lead_len;
    let end = s.len().saturating_sub(trail_len);
    if start > end {
        ""
    } else {
        &s[start..end]
    }
}

/// An ffmpeg input pad is a leading label of the form `[N:a]` / `[N:v]` where
/// N is the `-i` index (digits). These come from the command line, not the
/// graph, so they are exempt from the "must be produced" rule.
fn is_input_pad(label: &str) -> bool {
    let mut it = label.splitn(2, ':');
    let num = it.next().unwrap_or("");
    let kind = it.next().unwrap_or("");
    !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit())
        && (kind == "a" || kind == "v")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The proven-good graph shapes from this project's real ffmpeg dry-runs
    /// (all exited 0). The validator must NOT reject any of these — a
    /// false positive here would make the pre-flight gate refuse good mixes.
    #[test]
    fn known_good_bed_plus_loudnorm_passes() {
        let g = "anullsrc=cl=stereo:r=44100,aformat=channel_layouts=stereo:sample_rates=44100,atrim=end=40.167[a0];[a0]volume=0.8[mix];[mix]loudnorm=I=-14:TP=-1.5:LRA=11[aout]";
        assert!(is_valid_filter_complex(g), "{}", validate_filter_complex(g).join(" | "));
    }

    #[test]
    fn known_good_asplit_span_passes() {
        let g = "[0:a]aformat=channel_layouts=stereo:sample_rates=44100[a0];[1:a]asplit=2[sl1_0][sl1_1];[sl1_0]atrim=end=5.000,adelay=0|0[a1_0];[sl1_1]atrim=end=5.000,adelay=5000|5000[a1_1];[a0][a1_0][a1_1]amix=inputs=3:duration=first:dropout_transition=0:normalize=0[mix];[mix]loudnorm=I=-14:TP=-1.5:LRA=11[aout]";
        assert!(is_valid_filter_complex(g), "{}", validate_filter_complex(g).join(" | "));
    }

    #[test]
    fn known_good_per_lane_compressor_passes() {
        let g = "[0:a]aformat=channel_layouts=stereo:sample_rates=44100[a0];[1:a]atrim=start=0.000:end=33.000,aloop=loop=-1,atrim=end=8.000,volume=0.2512,adelay=2400|2400,acompressor=threshold=0.0100:ratio=2.0:attack=30.00:release=250.00:knee=2.00[a1];[a0][a1]amix=inputs=2:duration=first:dropout_transition=0:normalize=0[mix];[mix]loudnorm=I=-14:TP=-1.5:LRA=11[aout]";
        assert!(is_valid_filter_complex(g), "{}", validate_filter_complex(g).join(" | "));
    }

    /// The `[mix][aout]` wire (the no-bus-filters branch) is a REAL bug: a
    /// label-to-label part has no filter → ffmpeg "No such filter: ''". The
    /// validator must reject it.
    #[test]
    fn label_to_label_wire_is_rejected() {
        let g = "[a0]volume=0.8[mix];[mix][aout]";
        let iss = validate_filter_complex(g);
        assert!(iss.iter().any(|i| i.contains("no filter")), "{iss:?}");
    }

    /// The per-lane trailing-comma shape (`...adelay=...,[a1]`, what you get
    /// when the bus compressor is off) is a REAL bug → must be rejected.
    #[test]
    fn trailing_comma_before_closing_label_is_rejected() {
        let g = "[1:a]aloop=loop=-1,atrim=end=8,volume=0.8,adelay=2400|2400,[a1];[a0][a1]amix=inputs=2:duration=first:normalize=0[mix];[mix]loudnorm=I=-14:TP=-1.5:LRA=11[aout]";
        let iss = validate_filter_complex(g);
        assert!(iss.iter().any(|i| i.contains("dangling comma")), "{iss:?}");
    }

    /// The exact historic double-comma crash shape must be rejected.
    #[test]
    fn double_comma_after_adelay_is_rejected() {
        let g = "[1:a]aloop=loop=-1,atrim=end=8,adelay=2400|2400,,acompressor=threshold=0.01:ratio=2[a1]";
        let iss = validate_filter_complex(g);
        assert!(iss.iter().any(|i| i.contains("double comma") || i.contains("empty filter")), "{iss:?}");
    }

    /// A consumed label no part produces (dead reference) must be rejected.
    #[test]
    fn dead_label_reference_is_rejected() {
        let g = "[1:a]volume=0.5[a1];[dead][a1]amix=inputs=2:duration=first:normalize=0[mix];[mix]loudnorm=I=-14:TP=-1.5:LRA=11[aout]";
        let iss = validate_filter_complex(g);
        assert!(iss.iter().any(|i| i.contains("[dead]")), "{iss:?}");
    }
}

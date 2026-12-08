//! Log-message parsing: attributes `Program data:` lines to the program that
//! was executing when they were emitted.
//!
//! Runtime log grammar (agave `stable_log`):
//! `Program <id> invoke [<depth>]`, `Program <id> success`,
//! `Program <id> failed: <err>`, `Program log: …`, `Program data: <b64> …`,
//! `Program return: <id> <b64>`, `Program <id> consumed …`, `Log truncated`.

use base64::{Engine, engine::general_purpose::STANDARD};

use crate::PRECOMPILE_PROGRAM_IDS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramDataEntry {
    /// Index of the top-level instruction during which the line was logged.
    pub top_level_index: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ProgramData {
    pub entries: Vec<ProgramDataEntry>,
    pub truncated: bool,
    /// A top-level `invoke [1]` frame did not match the message's next
    /// non-precompile instruction (logs and message disagree); entries after
    /// it are attributed by counting frames only.
    pub frame_mismatch: bool,
}

/// Collects `Program data:` payloads emitted while `program_id` is on top of
/// the invocation stack. Lines with several base64 chunks (multi-slice
/// `sol_log_data`) are not Anchor `emit!` output and are skipped.
///
/// `top_level_programs` are the program ids of the message's top-level
/// instructions, in order. The k-th `invoke [1]` frame belongs to the k-th of
/// them that is *not* a precompile (precompiles run without an invoke log
/// line), which is how each entry gets the real top-level instruction index.
pub fn program_data(logs: &[String], program_id: &str, top_level_programs: &[&str]) -> ProgramData {
    let mut out = ProgramData::default();
    let mut stack: Vec<&str> = Vec::new();
    let logged_ixs: Vec<u32> = top_level_programs
        .iter()
        .enumerate()
        .filter(|(_, p)| !PRECOMPILE_PROGRAM_IDS.contains(p))
        .map(|(i, _)| i as u32)
        .collect();
    let mut frames_seen: usize = 0;
    let mut top_level: Option<u32> = None;

    for line in logs {
        if line == "Log truncated" {
            out.truncated = true;
            break;
        }
        let Some(rest) = line.strip_prefix("Program ") else { continue };

        if let Some(payload) = rest.strip_prefix("data: ") {
            if stack.last() == Some(&program_id)
                && let Some(ix) = top_level
            {
                let mut chunks = payload.split(' ');
                if let (Some(chunk), None) = (chunks.next(), chunks.next())
                    && let Ok(data) = STANDARD.decode(chunk)
                {
                    out.entries.push(ProgramDataEntry { top_level_index: ix, data });
                }
            }
            continue;
        }
        if rest.starts_with("log: ") || rest.starts_with("return: ") {
            continue;
        }

        let mut parts = rest.splitn(2, ' ');
        let (Some(id), Some(tail)) = (parts.next(), parts.next()) else { continue };
        if let Some(depth) = tail.strip_prefix("invoke [").and_then(|d| d.strip_suffix(']')) {
            if depth == "1" {
                stack.clear();
                let mapped = logged_ixs.get(frames_seen).copied();
                if mapped.and_then(|i| top_level_programs.get(i as usize)) != Some(&id) {
                    out.frame_mismatch = true;
                }
                top_level = Some(mapped.unwrap_or_else(|| top_level.map_or(frames_seen as u32, |i| i + 1)));
                frames_seen += 1;
            }
            stack.push(id);
        } else if (tail == "success" || tail.starts_with("failed")) && stack.last() == Some(&id) {
            stack.pop();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ESCROW: &str = "8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV";
    const CORE: &str = "CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d";
    const COMPUTE_BUDGET: &str = "ComputeBudget111111111111111111111111111111";
    const WRAPPER: &str = "Wrapper1111111111111111111111111111111111";
    const SYSTEM: &str = crate::SYSTEM_PROGRAM_ID;

    fn l(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn attributes_data_to_executing_program_and_top_level_index() {
        let logs = l(&[
            "Program ComputeBudget111111111111111111111111111111 invoke [1]",
            "Program ComputeBudget111111111111111111111111111111 success",
            &format!("Program {ESCROW} invoke [1]"),
            &format!("Program {CORE} invoke [2]"),
            "Program data: AAEC", // emitted by Core (inner), must be ignored
            &format!("Program {CORE} success"),
            "Program data: AQID",
            &format!("Program {ESCROW} consumed 100 of 200 compute units"),
            &format!("Program {ESCROW} success"),
            "Program data: BAUG", // nobody executing: ignored
            &format!("Program {ESCROW} invoke [1]"),
            "Program data: BwgJ CgsM", // multi-chunk: not Anchor emit!
            "Program data: !!!notbase64",
            "Program data: DQ4P",
            &format!("Program {ESCROW} success"),
        ]);
        let pd = program_data(&logs, ESCROW, &[COMPUTE_BUDGET, ESCROW, ESCROW]);
        assert!(!pd.truncated && !pd.frame_mismatch);
        assert_eq!(
            pd.entries,
            vec![
                ProgramDataEntry { top_level_index: 1, data: vec![1, 2, 3] },
                ProgramDataEntry { top_level_index: 2, data: vec![13, 14, 15] },
            ]
        );
    }

    #[test]
    fn escrow_invoked_via_cpi_still_counts() {
        let logs = l(&[
            "Program Wrapper1111111111111111111111111111111111 invoke [1]",
            &format!("Program {ESCROW} invoke [2]"),
            "Program data: AQID",
            &format!("Program {ESCROW} success"),
            "Program data: AAAA", // wrapper's own data
            "Program Wrapper1111111111111111111111111111111111 success",
        ]);
        let pd = program_data(&logs, ESCROW, &[WRAPPER]);
        assert_eq!(pd.entries, vec![ProgramDataEntry { top_level_index: 0, data: vec![1, 2, 3] }]);
    }

    #[test]
    fn truncation_flagged() {
        let logs = l(&[&format!("Program {ESCROW} invoke [1]"), "Log truncated"]);
        assert!(program_data(&logs, ESCROW, &[ESCROW]).truncated);
    }

    #[test]
    fn precompiles_do_not_shift_top_level_indexes() {
        // Message: [ed25519, transfer, escrow buy, compute budget]. The ed25519
        // precompile logs nothing, so the escrow frame is the 2nd `invoke [1]`
        // but the 3rd instruction (index 2).
        let ed25519 = crate::PRECOMPILE_PROGRAM_IDS[0];
        let logs = l(&[
            &format!("Program {SYSTEM} invoke [1]"),
            &format!("Program {SYSTEM} success"),
            &format!("Program {ESCROW} invoke [1]"),
            "Program data: AQID",
            &format!("Program {ESCROW} success"),
            &format!("Program {COMPUTE_BUDGET} invoke [1]"),
            &format!("Program {COMPUTE_BUDGET} success"),
        ]);
        let pd = program_data(&logs, ESCROW, &[ed25519, SYSTEM, ESCROW, COMPUTE_BUDGET]);
        assert!(!pd.frame_mismatch);
        assert_eq!(pd.entries, vec![ProgramDataEntry { top_level_index: 2, data: vec![1, 2, 3] }]);

        // Several precompiles, including one between other instructions.
        let secp = crate::PRECOMPILE_PROGRAM_IDS[1];
        let pd = program_data(&logs, ESCROW, &[ed25519, secp, SYSTEM, ed25519, ESCROW, COMPUTE_BUDGET]);
        assert_eq!(pd.entries[0].top_level_index, 4);
    }

    #[test]
    fn logs_disagreeing_with_the_message_are_flagged() {
        let logs =
            l(&[&format!("Program {ESCROW} invoke [1]"), "Program data: AQID", &format!("Program {ESCROW} success")]);
        let pd = program_data(&logs, ESCROW, &[SYSTEM]);
        assert!(pd.frame_mismatch);
        assert_eq!(pd.entries[0].top_level_index, 0);
        // More frames than instructions: indexes keep counting.
        let pd = program_data(&logs, ESCROW, &[]);
        assert!(pd.frame_mismatch);
        assert_eq!(pd.entries[0].top_level_index, 0);
    }
}

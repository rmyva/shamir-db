use super::event::JournalEventKind;

const CARRIED: &str = "carried=";

/// Intent evidence of an operation carried over from a refused run: how many
/// leading operations the run carries, then the recorded pre-state.
pub(in crate::shamir_db) fn carried_intent(count: usize, pre_state: Option<&str>) -> String {
    match pre_state {
        Some(pre_state) => format!("{CARRIED}{count};{pre_state}"),
        None => format!("{CARRIED}{count}"),
    }
}

/// The carried count, if the intent says it is carried, and the pre-state.
pub(in crate::shamir_db) fn split_carried(evidence: Option<&str>) -> (Option<usize>, Option<&str>) {
    let Some(rest) = evidence.and_then(|text| text.strip_prefix(CARRIED)) else {
        return (None, evidence);
    };
    let (count, pre_state) = match rest.split_once(';') {
        Some((count, pre_state)) => (count, Some(pre_state)),
        None => (rest, None),
    };
    match count.parse() {
        Ok(count) => (Some(count), pre_state),
        Err(_) => (None, evidence),
    }
}

/// The step-specific part of a journal event appended under an owned fence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaMigrationStep {
    pub kind: JournalEventKind,
    pub operation_index: Option<u32>,
    pub evidence: Option<String>,
}

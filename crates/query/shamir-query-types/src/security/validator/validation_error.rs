//! Field-bound validation error DTO.

use crate::wire::WireFault;
use serde::{Deserialize, Serialize};

/// A single validation refusal, represented only by a typed numeric fault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ValidationError(pub WireFault);

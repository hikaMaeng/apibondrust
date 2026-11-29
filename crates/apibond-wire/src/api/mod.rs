//! The native API families a backend may serve.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Api {
    Openai,
    Anthropic,
    Responses,
    Embeddings,
}

impl Api {
    /// The provider whose identifiers this family shares (state ownership is per provider).
    pub fn provider(self) -> &'static str {
        if self == Self::Anthropic { "anthropic" } else { "openai" }
    }
}

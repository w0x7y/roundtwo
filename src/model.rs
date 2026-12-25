use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Board {
    pub title: String,
    pub summary: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub generated_at: u64,
    pub source_dir: String,
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Section {
    pub title: Option<String>,
    pub description: Option<String>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub kind: MediaKind,
    pub shape: Shape,
    /// One file for a single, before then after for a pair, every option for a choice.
    pub files: Vec<MediaRef>,
    pub note: Option<String>,
    pub meta: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    Text,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    Single,
    Pair,
    Choice,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaRef {
    /// File name in the board's store: the content hash plus the extension.
    pub src: String,
    pub path: String,
    pub label: Option<String>,
    /// Content hash. The page resets an answer when this changes.
    pub hash: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub title: Option<String>,
    pub summary: Option<String>,
    #[serde(default)]
    pub include_unlisted: bool,
    #[serde(default)]
    pub sections: Vec<ManifestSection>,
    #[serde(default)]
    pub items: Vec<ManifestItem>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestSection {
    /// Unused. Accepted so older manifests still parse.
    #[serde(rename = "id")]
    pub _id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub items: Vec<ManifestItem>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestItem {
    pub id: Option<String>,
    pub title: Option<String>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub before_label: Option<String>,
    pub after_label: Option<String>,
    pub media: Option<String>,
    pub label: Option<String>,
    pub options: Option<Vec<String>>,
    pub option_labels: Option<Vec<String>>,
    pub note: Option<String>,
    #[serde(default)]
    pub meta: BTreeMap<String, String>,
}

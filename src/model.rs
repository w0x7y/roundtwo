use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Board {
    pub id: String,
    pub title: String,
    pub summary: Option<String>,
    #[serde(rename = "generatedAt")]
    pub generated_at: String,
    #[serde(rename = "sourceDir")]
    pub source_dir: String,
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Section {
    pub id: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub kind: ItemKind,
    pub before: Option<MediaRef>,
    pub after: Option<MediaRef>,
    pub media: Option<MediaRef>,
    pub note: Option<String>,
    pub meta: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum ItemKind {
    ImagePair,
    Image,
    VideoPair,
    Video,
    Audio,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaRef {
    pub src: String,
    pub path: String,
    pub label: Option<String>,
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
    pub id: Option<String>,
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
    pub note: Option<String>,
    #[serde(default)]
    pub meta: BTreeMap<String, String>,
}

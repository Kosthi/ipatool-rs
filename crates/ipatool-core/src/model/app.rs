use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// [`App::price`] of an app whose price is unknown (a search result Apple could not hydrate).
pub const UNKNOWN_PRICE: f64 = -1.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct App {
    #[serde(rename = "trackId")]
    pub id: i64,
    #[serde(rename = "bundleId")]
    pub bundle_id: String,
    #[serde(rename = "trackName")]
    pub name: String,
    pub version: Option<String>,
    /// Price in the storefront currency; `0.0` is free, negative is [`UNKNOWN_PRICE`].
    #[serde(default)]
    pub price: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl App {
    /// `"Free"`, `"$4.99"`, or `"?"` when the price is unknown.
    pub fn price_label(&self) -> String {
        if self.price < 0.0 {
            "?".to_string()
        } else if self.price == 0.0 {
            "Free".to_string()
        } else {
            format!("${:.2}", self.price)
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SearchResponse {
    #[serde(rename = "resultCount")]
    pub count: u32,
    pub results: Vec<App>,
}

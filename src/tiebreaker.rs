//! Optional Gemini Flash tiebreaker for matches the scorer is unsure of. It
//! only chooses among the candidates already found, and sees nothing but the
//! line and public Nexus metadata.

use crate::config::Config;
use crate::nexus_api::{http, int};
use crate::scorer::Scored;
use crate::util;
use serde_json::{json, Value};
use std::time::Duration;

const URL: &str = "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.5-flash-lite:generateContent";

const SYSTEM: &str = "You disambiguate Nexus Mods search results. You receive a user query \
and 2-5 candidate mods (each with name, author, summary, downloads, category). Reply with ONLY a JSON object: \
{\"mod_id\": <int>, \"reason\": \"<one short sentence>\"}. Choose the candidate whose name+summary best matches \
the query. If none clearly match, return {\"mod_id\": null, \"reason\": \"...\"}.";

fn key(cfg: &Config) -> Option<String> {
    [Some(cfg.text("gemini_api_key")), std::env::var("GEMINI_API_KEY").ok(), std::env::var("GOOGLE_API_KEY").ok()]
        .into_iter().flatten().find(|k| !k.is_empty())
}

/// (mod id, reason), or None when disabled, unreachable or undecided.
pub fn disambiguate(cfg: &Config, query: &str, scored: &[Scored]) -> Option<(i64, String)> {
    let key = key(cfg).filter(|_| !scored.is_empty())?;
    let shown = &scored[..scored.len().min(4)];
    let candidates: Vec<Value> = shown.iter().map(|s| json!({
        "mod_id": s.mod_id, "name": s.meta["name"], "author": s.meta["author"],
        "category_id": s.meta["category_id"],
        "summary": util::first_chars(s.meta["summary"].as_str().unwrap_or(""), 240),
        "downloads": s.meta["mod_downloads"], "endorsements": s.meta["endorsement_count"],
        "version": s.meta["version"],
    })).collect();
    let ask = json!({"query": query, "candidates": candidates}).to_string();
    let body = json!({
        "contents": [{"role": "user", "parts": [{"text": ask}]}],
        "systemInstruction": {"parts": [{"text": SYSTEM}]},
        "generationConfig": {"temperature": 0.0, "responseMimeType": "application/json", "maxOutputTokens": 128},
    });
    // The key travels in a header, so it can never show up in a logged URL.
    let answer: Value = http().post(URL).set("x-goog-api-key", &key).timeout(Duration::from_secs(15))
        .send_json(&body).ok()?.into_json().ok()?;
    read_answer(&answer, &shown.iter().map(|s| s.mod_id).collect::<Vec<_>>())
}

/// The model's choice, if it is one of the candidates it was given.
pub fn read_answer(answer: &Value, valid: &[i64]) -> Option<(i64, String)> {
    let text = answer["candidates"][0]["content"]["parts"][0]["text"].as_str()?;
    let choice: Value = serde_json::from_str(text).ok()?;
    let id = int(&choice["mod_id"]);
    valid.contains(&id).then(|| (id, util::first_chars(choice["reason"].as_str().unwrap_or(""), 200)))
}

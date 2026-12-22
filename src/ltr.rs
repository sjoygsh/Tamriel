//! Reads a trained LightGBM ranking model (its text format) and scores with it.

use crate::Res;

struct Tree {
    feature: Vec<usize>,
    threshold: Vec<f64>,
    decision: Vec<u8>,
    left: Vec<i32>,
    right: Vec<i32>,
    leaf: Vec<f64>,
}

pub struct Model {
    pub features: usize,
    trees: Vec<Tree>,
}

fn list<T: std::str::FromStr>(text: &str) -> Res<Vec<T>> {
    text.split_whitespace().map(|v| v.parse().map_err(|_| format!("bad number in the model: {v}"))).collect()
}

impl Model {
    pub fn parse(text: &str) -> Res<Model> {
        let mut blocks = text.split("\nTree=");
        let field = |block: &str, name: &str| -> Option<String> {
            block.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('=').map(String::from))
        };
        let last: usize = field(blocks.next().unwrap_or(""), "max_feature_idx")
            .and_then(|v| v.trim().parse().ok()).ok_or("not a LightGBM model")?;
        let mut trees = Vec::new();
        for block in blocks {
            let get = |name: &str| field(block, name).unwrap_or_default();
            let tree = Tree {
                feature: list(&get("split_feature"))?, threshold: list(&get("threshold"))?,
                decision: list(&get("decision_type"))?, left: list(&get("left_child"))?,
                right: list(&get("right_child"))?, leaf: list(&get("leaf_value"))?,
            };
            let n = tree.feature.len();
            let node_ok = |c: &i32| if *c >= 0 { (*c as usize) < n } else { (!*c as usize) < tree.leaf.len() };
            if tree.leaf.is_empty() || [tree.threshold.len(), tree.decision.len(), tree.left.len(), tree.right.len()] != [n; 4]
                || !tree.left.iter().chain(&tree.right).all(node_ok) || tree.feature.iter().any(|f| *f > last)
                || tree.decision.iter().any(|d| d & 1 != 0) {
                return Err("unsupported or damaged LightGBM model".into());
            }
            trees.push(tree);
        }
        Ok(Model { features: last + 1, trees })
    }

    pub fn predict(&self, row: &[f64]) -> f64 {
        self.trees.iter().map(|t| {
            if t.feature.is_empty() {
                return t.leaf[0];
            }
            let mut node = 0i32;
            for _ in 0..=t.feature.len() {
                let i = node as usize;
                let value = row[t.feature[i]];
                // Bits 2-3 say what counts as missing (1 = zero); bit 1 where missing goes.
                let missing = (t.decision[i] >> 2) & 3 == 1 && value.abs() <= 1e-35;
                let go_left = if missing { t.decision[i] & 2 != 0 } else { value <= t.threshold[i] };
                node = if go_left { t.left[i] } else { t.right[i] };
                if node < 0 {
                    return t.leaf[!node as usize];
                }
            }
            0.0
        }).sum()
    }
}

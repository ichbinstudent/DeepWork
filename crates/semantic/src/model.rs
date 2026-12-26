//! Runs the language model: a text becomes a vector of the length 1, and similar
//! texts get similar ones.

use std::path::Path;

use deepwork_core::coach::semantic::{MODEL_FILE, TOKENIZER_FILE};
use rten::{Model as Network, ModelOptions};
use rten_tensor::NdTensor;
use rten_tensor::prelude::*;

use crate::Done;
use crate::tokenizer::Tokenizer;

pub struct Model {
    tokenizer: Tokenizer,
    network: Network,
}

impl Model {
    pub fn load(folder: &Path) -> Done<Self> {
        let read = |name: &str| {
            let path = folder.join(name);
            std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
        };
        Ok(Self {
            tokenizer: Tokenizer::parse(&read(TOKENIZER_FILE)?)?,
            network: ModelOptions::with_all_ops().load(read(MODEL_FILE)?)?,
        })
    }

    pub fn embed(&self, text: &str) -> Done<Vec<f32>> {
        let tokens = self.tokenizer.encode(text);
        let shape = [1, tokens.len()];
        let mut inputs = Vec::new();
        for (name, values) in [
            ("attention_mask", vec![1; tokens.len()]),
            ("token_type_ids", vec![0; tokens.len()]),
            ("input_ids", tokens),
        ] {
            // Not every model wants all of them.
            if let Ok(id) = self.network.node_id(name) {
                inputs.push((id, NdTensor::from_data(shape, values).into()));
            }
        }
        let output = *self.network.output_ids().first().ok_or("no output")?;
        let [states] = self.network.run_n(inputs, [output], None)?;
        let states: NdTensor<f32, 3> = states.try_into()?;
        Ok(mean_direction(
            states.slice(0).iter().copied(),
            states.size(2),
        ))
    }
}

/// Adds up one vector of `size` per token, and scales the sum to the length 1.
fn mean_direction(states: impl Iterator<Item = f32>, size: usize) -> Vec<f32> {
    let mut sum = vec![0.0; size];
    for (at, value) in states.enumerate() {
        sum[at % size] += value;
    }
    let length = sum.iter().map(|x| x * x).sum::<f32>().sqrt();
    sum.iter_mut().for_each(|x| *x /= length.max(f32::EPSILON));
    sum
}

#[cfg(test)]
mod tests;

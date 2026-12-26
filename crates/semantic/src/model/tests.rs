use deepwork_core::testing::temp_dir;

use super::*;

#[test]
fn the_vectors_of_all_tokens_become_one_of_the_length_1() {
    let states = [1.0, 0.0, 5.0, 8.0, 0.0, 0.0];
    assert_eq!(mean_direction(states.into_iter(), 2), [0.6, 0.8]);
    let nothing = mean_direction([0.0; 4].into_iter(), 2);
    assert_eq!(nothing, [0.0, 0.0]);
}

#[test]
fn a_missing_or_damaged_model_is_an_error() {
    let folder = temp_dir();
    let error = || Model::load(&folder).err().unwrap().to_string();
    assert!(error().contains("cannot read"), "{}", error());
    let tokenizer = br#"{"model": {"unk_id": 0, "vocab": [["?", 0.0]]}}"#;
    std::fs::write(folder.join(TOKENIZER_FILE), tokenizer).unwrap();
    std::fs::write(folder.join(MODEL_FILE), "half a mod").unwrap();
    assert!(!error().contains("cannot read"), "{}", error());
}

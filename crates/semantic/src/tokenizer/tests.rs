use super::*;

fn tokenizer() -> Tokenizer {
    Tokenizer::parse(
        r#"{
            "version": "1.0",
            "model": {
                "type": "Unigram",
                "unk_id": 3,
                "vocab": [
                    ["<s>", 0.0], ["<pad>", 0.0], ["</s>", 0.0], ["<unk>", 0.0],
                    ["▁", -4.0], ["▁un", -3.0], ["▁under", -5.0], ["d", -6.0], ["e", -6.0],
                    ["r", -6.0], ["way", -4.0], ["w", -7.0], ["ä", -5.0]
                ]
            }
        }"#
        .as_bytes(),
    )
    .unwrap()
}

#[test]
fn a_word_is_split_the_likeliest_way() {
    let tokenizer = tokenizer();
    // Not "un" + "d" + "e" + "r", although "un" is likelier than "under".
    assert_eq!(tokenizer.encode("underway"), [0, 6, 10, 2]);
    assert_eq!(tokenizer.encode("  un \t way "), [0, 5, 4, 10, 2]);
    assert_eq!(tokenizer.encode(""), [0, 2]);
}

#[test]
fn unknown_characters_in_a_row_count_once() {
    let tokenizer = tokenizer();
    assert_eq!(tokenizer.encode("w日本w"), [0, 4, 11, 3, 11, 2]);
    // An "a" with two dots after it is an "ä", and a wide "ｗ" a "w".
    assert_eq!(tokenizer.encode("a\u{308}ｗ"), [0, 4, 12, 11, 2]);
}

#[test]
fn a_long_text_is_cut_off() {
    let tokens = tokenizer().encode(&"un ".repeat(1000));
    assert_eq!(tokens.len(), 256);
    assert_eq!(tokens[254..], [5, 2]);
}

#[test]
fn another_file_is_an_error() {
    assert!(Tokenizer::parse(b"{}").is_err());
}

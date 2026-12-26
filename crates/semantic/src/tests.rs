use super::*;

/// Counts letters instead of understanding anything.
fn embed(text: &str) -> Done<Vec<f32>> {
    if text.contains('!') {
        return Err("shouting".into());
    }
    let share = |letter| text.matches(letter).count() as f32 / text.len() as f32;
    Ok(['q', 'x'].map(share).to_vec())
}

fn run(input: &str) -> (Done, String) {
    let mut output = Vec::new();
    let done = rate_titles(input.as_bytes(), &mut output, embed);
    (done, String::from_utf8(output).unwrap())
}

#[test]
fn each_title_is_answered_with_what_it_means() {
    // "query: x" has one of both letters among its 8.
    let (done, output) = run("\"x\"\n\"qq\"\n\"Zwei \\\"x\\\"\"\n");
    done.unwrap();
    let rated: Vec<RatedTitle> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let titles: Vec<_> = rated.iter().map(|rated| rated.title.as_str()).collect();
    assert_eq!(titles, ["qq", "Zwei \"x\""]);
    assert_eq!(rated[0].meaning.goal, 0.125);
    assert!(rated[1].meaning.goal > 0.0);
}

#[test]
fn it_ends_with_its_input_and_with_the_first_error() {
    for input in ["", "\"goal\"\n"] {
        let (done, output) = run(input);
        assert!(done.is_ok());
        assert_eq!(output, "");
    }
    for input in ["goal\n", "\"goal\"\n\"title!\"\n\"next\"\n"] {
        let (done, output) = run(input);
        assert!(done.is_err());
        assert_eq!(output, "");
    }
}

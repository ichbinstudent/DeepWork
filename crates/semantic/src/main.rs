//! Rates what window titles mean for the goal of a Focus Coach session.
//!
//! The app starts this program in the user's account while a session runs, if the
//! user has downloaded the language model. That keeps the model out of the service,
//! and out of memory for the rest of the time.
//!
//! It reads the goal and then titles, each a JSON string on a line of its own, and
//! answers every title with a [`RatedTitle`]. It ends once its input does, also when
//! the app crashes. It opens no connections and writes no files.

mod model;
mod tokenizer;

use std::error::Error;
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::ExitCode;

use deepwork_core::coach::semantic::{DISTRACTION_TOPICS, EMPTY_TITLES};
use deepwork_core::coach::{RatedTitle, TitleMeaning};

use crate::model::Model;

type Done<T = ()> = Result<T, Box<dyn Error>>;

/// The model was trained with this in front of what is searched for.
const GOAL_PREFIX: &str = "query: ";

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let (Some(arg), None) = (args.next(), args.next()) else {
        eprintln!("Usage: deepwork-semantic <folder with the model>");
        return ExitCode::from(2);
    };
    if arg == "--version" {
        println!("deepwork-semantic {}", deepwork_core::VERSION);
        return ExitCode::SUCCESS;
    }
    // The user is working meanwhile, so one core is enough. Without this, the model
    // gets a thread for each.
    // SAFETY: there is no other thread yet.
    unsafe { std::env::set_var("RTEN_NUM_THREADS", "1") };
    let done = Model::load(Path::new(&arg)).and_then(|model| {
        let (input, output) = (std::io::stdin().lock(), std::io::stdout().lock());
        rate_titles(input, output, |text| model.embed(text))
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("deepwork-semantic: {error}");
            ExitCode::FAILURE
        }
    }
}

fn rate_titles(
    input: impl BufRead,
    mut output: impl Write,
    embed: impl Fn(&str) -> Done<Vec<f32>>,
) -> Done {
    let mut lines = input.lines();
    let Some(goal) = lines.next() else {
        return Ok(());
    };
    let goal: String = serde_json::from_str(&goal?)?;
    let goal = embed(&format!("{GOAL_PREFIX}{goal}"))?;
    let embed_all = |texts: &[&str]| {
        texts
            .iter()
            .map(|text| embed(text))
            .collect::<Done<Vec<_>>>()
    };
    let distractions = embed_all(DISTRACTION_TOPICS)?;
    let nothing = embed_all(EMPTY_TITLES)?;
    for line in lines {
        let title: String = serde_json::from_str(&line?)?;
        let meaning = TitleMeaning::compare(&embed(&title)?, &goal, &distractions, &nothing);
        serde_json::to_writer(&mut output, &RatedTitle { title, meaning })?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;

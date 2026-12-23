//! Spell checking with the dictionaries Windows has for the user's languages.
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ops::Range,
};
use windows::{
    System::UserProfile::GlobalizationPreferences,
    Win32::{
        Globalization::{
            CORRECTIVE_ACTION_GET_SUGGESTIONS, CORRECTIVE_ACTION_REPLACE, ISpellChecker,
            ISpellCheckerFactory, SpellCheckerFactory,
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage, CoTaskMemFree},
    },
    core::{AgileReference, HSTRING, PWSTR, Result},
};

/// Commit messages are mostly written in English, whatever the user's own languages are.
const ENGLISH: &str = "en-US";
const SUGGESTIONS: usize = 5;
/// Checked words kept before starting over, far more than one message has.
const REMEMBERED: usize = 10_000;

struct SystemSpelling {
    /// One checker per language, English first.
    checkers: Vec<AgileReference<ISpellChecker>>,
    /// The misspelled parts of each piece of text between spaces, so typing checks one word.
    checked: RefCell<HashMap<String, Vec<Range<usize>>>>,
}

/// The system's spell checker for English and the user's languages. Reading the dictionaries
/// takes a while, so call this away from the UI thread; the result can be used on any thread.
pub fn system_spelling() -> Option<Box<dyn desktop_core::Spelling + Send>> {
    let checkers = load().ok().filter(|checkers| !checkers.is_empty())?;
    Some(Box::new(SystemSpelling {
        checkers,
        checked: RefCell::default(),
    }))
}

fn load() -> Result<Vec<AgileReference<ISpellChecker>>> {
    // Keeps COM available to the checkers for the life of the process, without tying this
    // borrowed thread to an apartment.
    unsafe { CoIncrementMTAUsage() }?;
    let factory: ISpellCheckerFactory =
        unsafe { CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER) }?;
    let mut languages = vec![HSTRING::from(ENGLISH)];
    if let Ok(preferred) = GlobalizationPreferences::Languages() {
        languages.extend(preferred);
    }
    let mut seen = HashSet::new();
    Ok(languages
        .iter()
        .filter(|language| seen.insert(language.to_string()))
        .filter_map(|language| unsafe {
            factory
                .IsSupported(language)
                .ok()?
                .as_bool()
                .then_some(())?;
            AgileReference::new(&factory.CreateSpellChecker(language).ok()?).ok()
        })
        .collect())
}

/// The UTF-16 ranges of the words in `text` that `checker` does not know.
fn unknown(checker: &ISpellChecker, text: &HSTRING) -> Result<Vec<Range<usize>>> {
    let errors = unsafe { checker.Check(text) }?;
    let mut found = Vec::new();
    loop {
        let mut error = None;
        unsafe { errors.Next(&mut error) }.ok()?;
        let Some(error) = error else {
            return Ok(found);
        };
        let action = unsafe { error.CorrectiveAction() }?;
        if action == CORRECTIVE_ACTION_GET_SUGGESTIONS || action == CORRECTIVE_ACTION_REPLACE {
            let start = unsafe { error.StartIndex() }? as usize;
            found.push(start..start + unsafe { error.Length() }? as usize);
        }
    }
}

/// The UTF-8 byte offset in `text` of the UTF-16 offset `units`.
fn byte_offset(text: &str, units: usize) -> usize {
    let mut passed = 0;
    text.char_indices()
        .find(|(_, character)| {
            let reached = passed >= units;
            passed += character.len_utf16();
            reached
        })
        .map_or(text.len(), |(offset, _)| offset)
}

impl SystemSpelling {
    /// A word is misspelled when no language knows it: each checker rejects every word of
    /// the others' languages.
    fn check(&self, piece: &str) -> Result<Vec<Range<usize>>> {
        let text = HSTRING::from(piece);
        let mut checkers = self.checkers.iter();
        let Some(first) = checkers.next() else {
            return Ok(Vec::new());
        };
        let mut found = unknown(&first.resolve()?, &text)?;
        for checker in checkers {
            if found.is_empty() {
                break;
            }
            let others = unknown(&checker.resolve()?, &text)?;
            found.retain(|range| {
                others
                    .iter()
                    .any(|other| other.start < range.end && range.start < other.end)
            });
        }
        Ok(found
            .into_iter()
            .map(|range| byte_offset(piece, range.start)..byte_offset(piece, range.end))
            .collect())
    }

    /// The checkers to ask about `word`, best first: English last for a word it cannot have.
    fn checkers_for(&self, word: &str) -> impl Iterator<Item = &AgileReference<ISpellChecker>> {
        let first = usize::from(!word.is_ascii()).min(self.checkers.len());
        let (english, others) = self.checkers.split_at(first);
        others.iter().chain(english)
    }

    fn guesses(checker: &AgileReference<ISpellChecker>, word: &HSTRING) -> Result<Vec<String>> {
        let words = unsafe { checker.resolve()?.Suggest(word) }?;
        let mut found = Vec::new();
        while found.len() < SUGGESTIONS {
            let mut next = [PWSTR::null()];
            let mut count = 0;
            unsafe { words.Next(&mut next, Some(&mut count)) }.ok()?;
            if count == 0 || next[0].is_null() {
                break;
            }
            let guess = unsafe { next[0].to_string() };
            unsafe { CoTaskMemFree(Some(next[0].as_ptr().cast())) };
            found.extend(guess);
        }
        Ok(found)
    }
}

impl desktop_core::Spelling for SystemSpelling {
    fn misspelled(&self, text: &str) -> Vec<Range<usize>> {
        let mut checked = self.checked.borrow_mut();
        if checked.len() > REMEMBERED {
            checked.clear();
        }
        let mut found = Vec::new();
        for piece in text.split_whitespace() {
            // `split_whitespace` returns parts of `text` itself.
            let start = piece.as_ptr() as usize - text.as_ptr() as usize;
            if !checked.contains_key(piece) {
                checked.insert(piece.to_owned(), self.check(piece).unwrap_or_default());
            }
            found.extend(
                checked[piece]
                    .iter()
                    .map(|range| start + range.start..start + range.end),
            );
        }
        found
    }

    fn suggestions(&self, word: &str) -> Vec<String> {
        let text = HSTRING::from(word);
        let guesses: Vec<_> = self
            .checkers_for(word)
            .map(|checker| Self::guesses(checker, &text).unwrap_or_default())
            .collect();
        // The best of each language, then the second best, and so on.
        let mut found: Vec<String> = Vec::new();
        for rank in 0..SUGGESTIONS {
            for guess in guesses.iter().filter_map(|list| list.get(rank)) {
                if found.len() < SUGGESTIONS && !found.contains(guess) {
                    found.push(guess.clone());
                }
            }
        }
        found
    }

    fn learn(&self, word: &str) {
        // One language knowing the word is enough. This is the user's Windows dictionary.
        if let Some(Ok(checker)) = self.checkers_for(word).next().map(AgileReference::resolve) {
            let _ = unsafe { checker.Add(&HSTRING::from(word)) };
        }
        self.checked.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_become_byte_offsets() {
        let text = "🧪é teh";
        assert_eq!(byte_offset(text, 0), 0);
        assert_eq!(byte_offset(text, 2), 4);
        assert_eq!(byte_offset(text, 4), 7);
        assert_eq!(byte_offset(text, 7), text.len());
    }

    #[test]
    fn windows_finds_and_corrects_misspelled_words() {
        // Loaded away from the thread that uses it, as the app does.
        let Some(spelling) = std::thread::spawn(system_spelling).join().unwrap() else {
            eprintln!("skipped: Windows has no spelling dictionary here");
            return;
        };
        let text = "🧪 Correct the wurld, the the and (speling)";
        let found = |text: &str| -> Vec<String> {
            spelling
                .misspelled(text)
                .into_iter()
                .map(|range| text[range].to_owned())
                .collect()
        };
        assert_eq!(found(text), ["wurld", "speling"]);
        assert_eq!(found(text), ["wurld", "speling"], "remembered words");
        assert!(spelling.suggestions("wurld").contains(&"world".to_owned()));
        assert!(spelling.suggestions("speling").len() <= SUGGESTIONS);
        assert!(found("").is_empty());
    }
}

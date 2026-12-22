use super::*;
use gpui_component::input::SpellChecker;
use std::{cell::RefCell, collections::HashSet, ops::Range, rc::Rc};

/// The opt-in preview uses a fixed dictionary fixture to exercise GPUI's
/// correction menu without changing the OS dictionary.
#[derive(Default)]
struct PreviewSpelling {
    accepted: RefCell<HashSet<String>>,
}

impl SpellChecker for PreviewSpelling {
    fn misspelled_words(&self, text: &str, _: &App) -> Vec<Range<usize>> {
        let accepted = self.accepted.borrow();
        text.match_indices("teh")
            .filter(|(start, word)| {
                let end = start + word.len();
                !accepted.contains(*word)
                    && !text[..*start]
                        .chars()
                        .next_back()
                        .is_some_and(char::is_alphabetic)
                    && !text[end..].chars().next().is_some_and(char::is_alphabetic)
            })
            .map(|(start, word)| start..start + word.len())
            .collect()
    }

    fn guesses(&self, word: &str, _: &App) -> Vec<SharedString> {
        if word == "teh" {
            vec!["the".into()]
        } else {
            Vec::new()
        }
    }

    fn learn(&self, word: &str, _: &mut App) {
        self.accepted.borrow_mut().insert(word.to_owned());
    }
}

impl Shell {
    pub(super) fn configure_spelling(&self, cx: &mut Context<Self>) {
        let checker = (self.services.capabilities.spellcheck
            && self.settings.value(Key::Spellcheck) == Value::Toggle(true))
        .then(|| Rc::new(PreviewSpelling::default()) as Rc<dyn SpellChecker>);
        let (summary, description) = {
            let draft = self.draft(cx);
            (draft.summary.clone(), draft.description.clone())
        };
        summary.update(cx, |field, cx| field.set_spell_checker(checker.clone(), cx));
        description.update(cx, |field, cx| field.set_spell_checker(checker, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn controlled_suggestion_uses_exact_unicode_byte_range(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let checker = PreviewSpelling::default();
            let text = "🧪 teh whether tehnique";
            let ranges = checker.misspelled_words(text, cx);
            assert_eq!(ranges.len(), 1);
            assert_eq!(ranges[0], 5..8);
            assert_eq!(
                checker.guesses(&text[ranges[0].clone()], cx),
                [SharedString::from("the")]
            );
            checker.learn("teh", cx);
            assert!(checker.misspelled_words(text, cx).is_empty());
        });
    }
}

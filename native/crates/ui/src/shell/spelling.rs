use super::*;
use gpui_component::input::SpellChecker;
use std::{ops::Range, rc::Rc};

/// Lets the text fields use the platform's spell checker.
struct FieldSpelling(Box<dyn desktop_core::Spelling + Send>);

impl SpellChecker for FieldSpelling {
    fn misspelled_words(&self, text: &str, _: &App) -> Vec<Range<usize>> {
        self.0.misspelled(text)
    }

    fn guesses(&self, word: &str, _: &App) -> Vec<SharedString> {
        self.0
            .suggestions(word)
            .into_iter()
            .map(Into::into)
            .collect()
    }

    fn learn(&self, word: &str, _: &mut App) {
        self.0.learn(word);
    }
}

impl Shell {
    /// Reads the dictionaries in the background; the commit fields are checked once they are
    /// there. Without any, Options shows the setting as unavailable.
    pub(super) fn load_spelling(&mut self, cx: &mut Context<Self>) {
        let Some(load) = self.services.spelling.take() else {
            return;
        };
        let worker = cx.background_spawn(async move { load() });
        cx.spawn(async move |weak, cx| {
            let loaded = worker.await;
            let _ = weak.update(cx, |shell, cx| {
                shell.services.capabilities.spellcheck = loaded.is_some();
                shell.spelling =
                    loaded.map(|spelling| Rc::new(FieldSpelling(spelling)) as Rc<dyn SpellChecker>);
                shell.configure_spelling(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn configure_spelling(&self, cx: &mut Context<Self>) {
        let checker = self
            .spelling
            .clone()
            .filter(|_| self.settings.value(Key::Spellcheck) == Value::Toggle(true));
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
    use gpui::TestAppContext;

    struct Fixture;

    impl desktop_core::Spelling for Fixture {
        fn misspelled(&self, text: &str) -> Vec<Range<usize>> {
            text.match_indices("teh")
                .map(|(start, word)| start..start + word.len())
                .collect()
        }

        fn suggestions(&self, _: &str) -> Vec<String> {
            vec!["the".into()]
        }

        fn learn(&self, _: &str) {}
    }

    #[gpui::test]
    async fn commit_fields_are_checked_once_dictionaries_load(cx: &mut TestAppContext) {
        let (shell, mut window) = super::super::tests::open(cx).await;
        let marked = |shell: &Entity<Shell>, window: &mut gpui::VisualTestContext| {
            shell.update_in(window, |shell, window, cx| {
                let summary = shell.draft(cx).summary.clone();
                summary.update(cx, |field, cx| {
                    field.set_value("fix teh build", window, cx);
                    // The word at the cursor, which is what the menu corrects.
                    field.set_selected_range(5..5, cx);
                });
            });
            window.dispatch_action(gpui_component::input::CorrectSpelling {
                replacement: "the".into(),
            });
            window.run_until_parked();
            shell.read_with(window, |shell, cx| {
                shell.draft(cx).summary.read(cx).value() == "fix the build"
            })
        };
        shell.update_in(&mut window, |shell, window, cx| {
            shell.load(RepositoryId(1), window, cx);
        });
        window.run_until_parked();
        shell.update_in(&mut window, |shell, window, cx| {
            assert!(!shell.services.capabilities.spellcheck);
            let summary = shell.draft(cx).summary.clone();
            summary.update(cx, |field, cx| field.focus(window, cx));
        });
        window.run_until_parked();
        assert!(!marked(&shell, &mut window));

        shell.update(&mut window, |shell, cx| {
            shell.services.spelling = Some(Box::new(|| Some(Box::new(Fixture))));
            shell.load_spelling(cx);
        });
        window.run_until_parked();
        shell.read_with(&window, |shell, _| {
            assert!(shell.services.capabilities.spellcheck)
        });
        assert!(marked(&shell, &mut window));

        shell.update_in(&mut window, |shell, window, cx| {
            shell.set_preference(Key::Spellcheck, Value::Toggle(false), window, cx)
        });
        assert!(!marked(&shell, &mut window));
    }
}

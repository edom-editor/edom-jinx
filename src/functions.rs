//! The functions of this package other code calls, exported to the registry (edom decision
//! 0184, docs/spec/packages/jinx.md R42 and R43). jinx's own helpers for these
//! (`jinx--word-valid-p`) are internal, so the exports are edom's names, `edom-jinx-...`
//! (design §8.7): what `jinx-correct` already asks of a word, and the personal word list
//! `@word` adds to.

use edom_api::{here, Ed, Effect, Function, Value, WireError, BAD_INPUT};

use crate::{
    misspelled_in, spell_languages, spell_mut, spell_ref, spell_require_checker,
    spell_sync_checker, Jinx,
};

pub(crate) fn define(ed: &mut Ed) -> Result<(), WireError> {
    ed.define_function(
        Function::new(
            "edom-jinx-word-valid-p",
            "Whether WORD is spelled right, as jinx-mode judges it: accepted by the personal or \
             this session's word list (capitalised too when its lower case is listed), or by \
             any language of jinx-languages. Fails when there is no spell checker.",
            here!(),
        )
        .effect(Effect::Pure)
        .run(|ed, args| {
            let [Value::Str(word)] = args else {
                return Err(WireError::new(
                    BAD_INPUT,
                    "edom-jinx-word-valid-p takes one string, the word",
                ));
            };
            spell_require_checker(ed)?;
            spell_sync_checker(ed);
            if let Some(right) = spell_ref(ed).verdict(word) {
                return Ok(Value::Bool(right));
            }
            let checker = ed.spell_checker().expect("checked above");
            let languages = spell_languages(ed);
            let right = misspelled_in(&*checker, std::slice::from_ref(word), &languages).is_empty();
            spell_mut(ed).known.insert(word.clone(), right);
            Ok(Value::Bool(right))
        }),
    )?;
    ed.define_function(
        Function::new(
            "edom-jinx-personal-words",
            "The words of the personal word list (jinx-correct's @word), sorted.",
            here!(),
        )
        .effect(Effect::Pure)
        .run(|ed, args| {
            if !args.is_empty() {
                return Err(WireError::new(
                    BAD_INPUT,
                    "edom-jinx-personal-words takes no arguments",
                ));
            }
            Ok(Value::List(
                ed.spell_personal_words()
                    .into_iter()
                    .map(Value::Str)
                    .collect(),
            ))
        }),
    )
}

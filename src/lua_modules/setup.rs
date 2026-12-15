use nvim_oxi::{
    Dictionary, Function, Object,
    api::types::LogLevel,
    serde::{DeserializeError, Deserializer},
};

use crate::{
    CONFIG,
    config::{TenonConfig, user::TenonUserConfig},
    lua_modules::entries,
    utils::notify,
};

/// Initialize the plugin configuration. Validation failures come back as a
/// tagged error table rather than a raised Lua error, because raising would
/// unwind through this extern "C" frame and the Rust ABI turns that into a
/// process abort. A second call warns and returns nil, leaving the first
/// config in place.
pub fn setup_fn() -> Function<Object, Object> {
    Function::from_fn_mut(|conf: Object| {
        if CONFIG.get().is_some() {
            notify(
                "[tenon.nvim] setup() called after config already initialized; ignoring",
                LogLevel::Warn,
            );
            return Object::nil();
        }
        match deserialize_user_config(conf).and_then(TenonConfig::try_from) {
            Err(e) => {
                let mut res = Dictionary::new();
                res.insert("ok", false);
                res.insert("error", e.to_string());
                res.into()
            }
            Ok(config) => {
                let _ = CONFIG.set(config);
                let mut res = Dictionary::new();
                res.insert("ok", true);
                res.insert("entries", entries());
                res.into()
            }
        }
    })
}

/// Structural errors carry the serde field chain of the offending value.
/// Paths stop at `#[serde(flatten)]` boundaries (DirectiveConfig.source):
/// errors past a flatten point carry only their inner message.
fn deserialize_user_config(conf: Object) -> Result<TenonUserConfig, nvim_oxi::Error> {
    match serde_path_to_error::deserialize(Deserializer::new(conf)) {
        Ok(v) => Ok(v),
        Err(e) => Err(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
            msg: format!("{}: {}", e.path(), e.inner()),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::user::{GotoKeyword, GotoTargetUserConfig, InstructionUserConfig};
    use nvim_oxi::Array;
    use std::path::Path;

    #[test]
    fn deserialize_error_includes_field_path() {
        let agent = Dictionary::from_iter([
            ("model", Object::from(123i64)),
            (
                "directive",
                Object::from(Array::from_iter(Vec::<Object>::new())),
            ),
            (
                "tool_names",
                Object::from(Array::from_iter(Vec::<Object>::new())),
            ),
            (
                "choreos",
                Object::from(Array::from_iter(Vec::<Object>::new())),
            ),
        ]);
        let agent_category = Dictionary::from_iter([
            (
                "definitions",
                Object::from(Dictionary::from_iter([("main", Object::from(agent))])),
            ),
            ("default", Object::from("main")),
        ]);
        let conf = Dictionary::from_iter([("agent", Object::from(agent_category))]);

        let err = deserialize_user_config(Object::from(conf))
            .expect_err("invalid type for agent.definitions.main.model should reject");

        assert!(
            err.to_string().contains("agent.definitions.main.model"),
            "got: {err}"
        );
    }

    #[test]
    fn deserialize_error_names_empty_directive_element() {
        let agent = Dictionary::from_iter([
            (
                "model",
                Object::from(Dictionary::from_iter([("id", Object::from("fast"))])),
            ),
            (
                "directive",
                Object::from(Array::from_iter([Object::from(Dictionary::new())])),
            ),
        ]);
        let agent_category = Dictionary::from_iter([
            (
                "definitions",
                Object::from(Dictionary::from_iter([("main", Object::from(agent))])),
            ),
            ("default", Object::from("main")),
        ]);
        let conf = Dictionary::from_iter([("agent", Object::from(agent_category))]);

        let err = deserialize_user_config(Object::from(conf))
            .expect_err("empty dictionary as a directive element should reject");

        assert!(
            err.to_string()
                .contains("agent.definitions.main.directive[0]"),
            "got: {err}"
        );
    }

    #[test]
    fn deserialize_error_names_missing_model_default_fields() {
        let definitions = Dictionary::from_iter([(
            "fast",
            Object::from(Dictionary::from_iter([
                ("connector", Object::from("local")),
                ("name", Object::from("llama3")),
            ])),
        )]);
        let model = Dictionary::from_iter([("definitions", Object::from(definitions))]);
        let conf = Dictionary::from_iter([("model", Object::from(model))]);

        let err = deserialize_user_config(Object::from(conf))
            .expect_err("model category missing `default` should reject");
        assert!(
            err.to_string().contains("model: missing field 'default'"),
            "got: {err}"
        );

        let model = Dictionary::from_iter([
            ("definitions", Object::from(Dictionary::new())),
            ("default", Object::from(Dictionary::new())),
        ]);
        let conf = Dictionary::from_iter([("model", Object::from(model))]);

        let err = deserialize_user_config(Object::from(conf))
            .expect_err("model.default missing `text` should reject");
        assert!(
            err.to_string()
                .contains("model.default: missing field 'text'"),
            "got: {err}"
        );
    }

    #[test]
    fn deserialize_agent_category_without_default_succeeds() {
        let definitions = Dictionary::from_iter([(
            "main",
            Object::from(Dictionary::from_iter([(
                "model",
                Object::from(Dictionary::from_iter([("id", Object::from("fast"))])),
            )])),
        )]);
        let agent = Dictionary::from_iter([("definitions", Object::from(definitions))]);
        let conf = Dictionary::from_iter([("agent", Object::from(agent))]);

        let parsed = deserialize_user_config(Object::from(conf))
            .expect("agent category without `default` deserializes: default is optional");
        assert!(parsed.agent.unwrap().default.is_none());
    }

    #[test]
    fn deserialize_error_names_missing_agent_category_fields() {
        let agent = Dictionary::from_iter([("default", Object::from("main"))]);
        let conf = Dictionary::from_iter([("agent", Object::from(agent))]);

        let err = deserialize_user_config(Object::from(conf))
            .expect_err("agent category missing `definitions` should reject");
        assert!(
            err.to_string()
                .contains("agent: missing field 'definitions'"),
            "got: {err}"
        );
    }

    #[test]
    fn deserialize_error_names_unknown_hook_variant() {
        let hook = Dictionary::from_iter([
            ("name", Object::from("notify")),
            ("command", Object::from("echo done")),
            ("type", Object::from("bogus")),
        ]);
        let conf = Dictionary::from_iter([(
            "hooks",
            Object::from(Array::from_iter([Object::from(hook)])),
        )]);

        let err = deserialize_user_config(Object::from(conf))
            .expect_err("unknown hook type variant should reject during deserialization");

        assert!(err.to_string().contains("hooks[0].type"), "got: {err}");
    }

    fn table(entries: Vec<(&str, Object)>) -> Object {
        Object::from(Dictionary::from_iter(entries))
    }

    fn array(items: Vec<Object>) -> Object {
        Object::from(Array::from_iter(items))
    }

    fn goto_entry(to: Object, extra: Vec<(&str, Object)>) -> Object {
        let mut entries = vec![("to", to)];
        entries.extend(extra);
        table(entries)
    }

    fn choreo_category(definition: Vec<(&str, Object)>) -> Object {
        table(vec![("greet", table(definition))])
    }

    #[test]
    fn deserialize_choreos_category() {
        let category = choreo_category(vec![
            ("description", Object::from("Greets")),
            (
                "moves",
                array(vec![
                    table(vec![
                        ("title", Object::from("Ask")),
                        ("instruction", Object::from("Hello")),
                        (
                            "goto",
                            array(vec![
                                goto_entry(
                                    Object::from(2i64),
                                    vec![
                                        ("condition", Object::from("again")),
                                        ("output_to_choreo_memory", Object::from("note")),
                                    ],
                                ),
                                goto_entry(Object::from("end"), vec![]),
                            ]),
                        ),
                    ]),
                    table(vec![
                        ("title", Object::from("Bye")),
                        (
                            "instruction",
                            table(vec![("file", Object::from("farewell.md"))]),
                        ),
                    ]),
                ]),
            ),
        ]);

        let parsed = deserialize_user_config(table(vec![("choreos", category)]))
            .expect("valid choreo definitions deserialize");
        let definitions = parsed.choreos.unwrap();
        assert_eq!(definitions.len(), 1);
        let greet = &definitions["greet"];
        assert!(greet.title.is_none());
        assert_eq!(greet.description, "Greets");
        assert_eq!(greet.moves.len(), 2);
        assert!(
            matches!(&greet.moves[0].instruction, InstructionUserConfig::Text(text) if text == "Hello")
        );
        assert!(matches!(
            greet.moves[0].goto.as_slice(),
            [first, last]
                if matches!(&first.to, GotoTargetUserConfig::Move(2))
                    && first.condition.as_deref() == Some("again")
                    && first.output_to_choreo_memory.as_deref() == Some("note")
                    && matches!(&last.to, GotoTargetUserConfig::Keyword(GotoKeyword::End))
                    && last.condition.is_none()
        ));
        assert!(matches!(
            &greet.moves[1].instruction,
            InstructionUserConfig::File { file } if file == Path::new("farewell.md")
        ));
        assert!(greet.moves[1].goto.is_empty());
    }

    #[test]
    fn deserialize_error_names_choreo_definition_paths() {
        let instruction = || table(vec![("instruction", Object::from("Hello"))]);
        let a_move = |extra: Vec<(&str, Object)>| {
            let mut entries = vec![("title", Object::from("Ask"))];
            entries.extend(extra);
            table(entries)
        };
        let goto = |entries: Vec<Object>| ("goto", array(entries));
        for (category, expected) in [
            (
                choreo_category(vec![
                    ("description", Object::from("Greets")),
                    ("titel", Object::from("Typo")),
                    (
                        "moves",
                        array(vec![a_move(vec![("instruction", Object::from("Hello"))])]),
                    ),
                ]),
                "choreos.greet.titel: unknown field 'titel'",
            ),
            (
                choreo_category(vec![
                    ("description", Object::from("Greets")),
                    ("moves", array(vec![instruction()])),
                ]),
                "choreos.greet.moves[0]: missing field 'title'",
            ),
            (
                choreo_category(vec![
                    ("description", Object::from("Greets")),
                    (
                        "moves",
                        array(vec![
                            a_move(vec![("instruction", Object::from("Hello"))]),
                            table(vec![("title", Object::from("Bye"))]),
                        ]),
                    ),
                ]),
                "choreos.greet.moves[1]: missing field 'instruction'",
            ),
            (
                choreo_category(vec![
                    ("description", Object::from("Greets")),
                    (
                        "moves",
                        array(vec![a_move(vec![
                            ("instruction", Object::from("Hello")),
                            goto(vec![
                                goto_entry(Object::from("end"), vec![]),
                                goto_entry(Object::from(2i64), vec![("cond", Object::from("c"))]),
                            ]),
                        ])]),
                    ),
                ]),
                "choreos.greet.moves[0].goto[1].cond: unknown field 'cond'",
            ),
            (
                choreo_category(vec![
                    ("description", Object::from("Greets")),
                    (
                        "moves",
                        array(vec![a_move(vec![
                            ("instruction", Object::from("Hello")),
                            goto(vec![goto_entry(Object::from(true), vec![])]),
                        ])]),
                    ),
                ]),
                "choreos.greet.moves[0].goto[0].to",
            ),
            (
                choreo_category(vec![
                    ("description", Object::from("Greets")),
                    (
                        "moves",
                        array(vec![a_move(vec![(
                            "instruction",
                            table(vec![
                                ("file", Object::from("farewell.md")),
                                ("extra", Object::from(1i64)),
                            ]),
                        )])]),
                    ),
                ]),
                "choreos.greet.moves[0].instruction",
            ),
        ] {
            let err = deserialize_user_config(table(vec![("choreos", category)]))
                .expect_err("invalid choreo definition should reject");
            assert!(err.to_string().contains(expected), "got: {err}");
        }

        let err = deserialize_user_config(table(vec![(
            "choreo",
            table(vec![(
                "greet",
                table(vec![("description", Object::from("Greets"))]),
            )]),
        )]))
        .expect_err("old `choreo` key should reject");
        assert!(
            err.to_string().contains("unknown field 'choreo'"),
            "got: {err}"
        );
    }

    #[test]
    fn deserialize_error_on_text_directive_without_exactly_one_content() {
        for directive in [
            table(vec![
                ("type", Object::from("text")),
                ("id", Object::from("Custom")),
                ("value", Object::from("inline")),
                ("path", Object::from("notes.md")),
            ]),
            table(vec![
                ("type", Object::from("text")),
                ("id", Object::from("Custom")),
            ]),
        ] {
            let agent = table(vec![
                (
                    "model",
                    Object::from(table(vec![("id", Object::from("fast"))])),
                ),
                ("directive", array(vec![directive])),
            ]);
            let agent_category = table(vec![
                ("definitions", table(vec![("main", Object::from(agent))])),
                ("default", Object::from("main")),
            ]);
            let conf = table(vec![("agent", Object::from(agent_category))]);

            let err = deserialize_user_config(Object::from(conf))
                .expect_err("a text directive takes exactly one of `value` or `path`");
            assert!(
                err.to_string()
                    .contains("agent.definitions.main.directive[0]"),
                "got: {err}"
            );
        }
    }
}

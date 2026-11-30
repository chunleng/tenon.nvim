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
    use nvim_oxi::Array;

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
            .err()
            .expect("invalid type for agent.definitions.main.model should reject");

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
            .err()
            .expect("empty dictionary as a directive element should reject");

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
            .err()
            .expect("model category missing `default` should reject");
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
            .err()
            .expect("model.default missing `text` should reject");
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
            .err()
            .expect("agent category missing `definitions` should reject");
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
            .err()
            .expect("unknown hook type variant should reject during deserialization");

        assert!(err.to_string().contains("hooks[0].type"), "got: {err}");
    }
}

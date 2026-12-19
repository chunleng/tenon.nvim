use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use nvim_oxi::{Dictionary, Result as OxiResult, mlua::lua};

use crate::{
    chat::choreo::Choreo, config::TenonConfig, directive::Directive,
    lua_modules::create_lua_module, ui::ChatWindow, utils::GLOBAL_EXECUTION_HANDLER,
};

pub static CHAT_WINDOW: OnceLock<Arc<Mutex<ChatWindow>>> = OnceLock::new();

pub fn get_chat_window() -> Arc<Mutex<ChatWindow>> {
    CHAT_WINDOW
        .get_or_init(|| Arc::new(Mutex::new(ChatWindow::new())))
        .clone()
}

pub static CONFIG: OnceLock<TenonConfig> = OnceLock::new();

#[cfg(test)]
use std::cell::RefCell;

#[cfg(test)]
thread_local! {
    /// Test-only override read before the global CONFIG.
    static CONFIG_OVERRIDE: RefCell<Option<TenonConfig>> = const { RefCell::new(None) };
}

pub fn get_application_config() -> TenonConfig {
    // The override mechanism only exists for tests; production pays no thread-local lookup.
    #[cfg(test)]
    if let Some(config) = CONFIG_OVERRIDE.with(|c| c.borrow().clone()) {
        return config;
    }
    // Invariant: every Lua entrypoint function is created only by a successful
    // setup() call, which sets CONFIG before handing the entries out. Reaching
    // this with CONFIG unset means an entrypoint bypassed that construction -
    // a programmer error, so failing loudly is the correct response.
    CONFIG.get().expect("config initialized by setup()").clone()
}

/// Scoped test override for the global CONFIG. While alive, every
/// `get_application_config()` call on this thread returns the override instead
/// of touching the global OnceLock; dropping it reverts automatically.
#[cfg(test)]
pub struct ConfigOverride;

#[cfg(test)]
impl ConfigOverride {
    pub fn set(config: TenonConfig) -> Self {
        CONFIG_OVERRIDE.with(|c| *c.borrow_mut() = Some(config));
        Self
    }
}

#[cfg(test)]
impl Drop for ConfigOverride {
    fn drop(&mut self) {
        CONFIG_OVERRIDE.with(|c| *c.borrow_mut() = None);
    }
}

pub static DIRECTIVE_REGISTRY: OnceLock<HashMap<String, Directive>> = OnceLock::new();

pub fn get_directive_registry() -> HashMap<String, Directive> {
    DIRECTIVE_REGISTRY
        .get_or_init(directive::load_system_directives)
        .clone()
}

pub static CHOREO_REGISTRY: OnceLock<HashMap<String, Arc<Choreo>>> = OnceLock::new();

pub fn get_choreo_registry() -> HashMap<String, Arc<Choreo>> {
    CHOREO_REGISTRY
        .get_or_init(|| {
            chat::choreo::load_system_choreos()
                .into_iter()
                .map(|c| (c.id.clone(), c))
                .collect()
        })
        .clone()
}

mod agent;
mod chat;
mod clients;
mod config;
mod constants;
mod directive;
mod hooks;
mod lua_modules;
mod mcp;
mod rag;
mod tools;
mod ui;
mod utils;

/// Test-only surface for the `tests` cdylib crate. Reaching private internals
/// from outside the lib would otherwise be impossible; keep this minimal.
#[doc(hidden)]
pub mod test_exports {
    pub mod agent {
        pub mod engine {
            pub use crate::agent::engine::AgenticStreamEngine;
        }
    }
    pub mod chat {
        pub use crate::chat::{ChatSession, PendingAction};
        pub mod ask_question {
            pub use crate::tools::ask_question::{Question, QuestionResult};
        }
        pub mod history {
            pub use crate::chat::history::{
                ChatHistory, SessionMetadata, load_history_entries, save_to_history,
            };
        }
        pub mod project_skills {
            pub use crate::chat::project_skills::discover;
        }
    }
    pub mod config {
        pub use crate::config::TenonConfig;
        pub mod user {
            pub use crate::config::user::TenonUserConfig;
        }
    }
    pub mod ui {
        pub use crate::get_chat_window;
        pub use crate::ui::{BasicWidget, ChatWindow, NvimBuffer, NvimBufferOption};
    }
    pub mod tools {
        pub use crate::tools::TenonTool;
        pub mod use_choreo {
            pub use crate::tools::use_choreo::UseChoreo;
        }
    }
}

#[nvim_oxi::plugin]
fn tenon_core() -> OxiResult<Dictionary> {
    // Define highlight groups for sign icons using Lua to support integer ctermfg
    let _ = lua()
        .load(
            r#"
            vim.api.nvim_set_hl(0, 'TenonSignUser', { fg = '#6f95d8', ctermfg = 12 })
            vim.api.nvim_set_hl(0, 'TenonSignImage', { fg = '#6f95d8', ctermfg = 12 })
            vim.api.nvim_set_hl(0, 'TenonSignAssistantReasoning', { fg = '#939393', ctermfg = 8 })
            vim.api.nvim_set_hl(0, 'TenonSignAssistantTalk', { fg = '#6d9c10', ctermfg = 2 })
            vim.api.nvim_set_hl(0, 'TenonSignTool', { fg = '#d0d0d0', ctermfg = 15 })
            vim.api.nvim_set_hl(0, 'TenonLineAssistantReasoning', { link = 'Comment' })
            vim.api.nvim_set_hl(0, 'TenonLineTool', { link = 'Comment' })
            vim.api.nvim_set_hl(0, 'TenonLineToolSuccess', { fg = '#5f5f00', ctermfg = 58 })
            vim.api.nvim_set_hl(0, 'TenonLineToolError', { fg = '#870000', ctermfg = 88 })
            vim.api.nvim_set_hl(0, 'TenonSignProcessing', { fg = '#939393', ctermfg = 8 })
            vim.api.nvim_set_hl(0, 'TenonLineProcessing', { fg = '#939393', ctermfg = 8 })
            vim.api.nvim_set_hl(0, 'TenonSignSelectRecommended', { fg = '#6f95d8', ctermfg = 12 })
            vim.api.nvim_set_hl(0, 'TenonSignSelectFreeText', { fg = '#6f95d8', ctermfg = 12 })
            vim.api.nvim_set_hl(0, 'TenonSignSelectBullet', { fg = '#939393', ctermfg = 8 })
            vim.api.nvim_set_hl(0, 'TenonLineInputTitle', { fg = '#939393', ctermfg = 8, bold = true })
            vim.api.nvim_set_hl(0, 'TenonGaugeBar', { fg = '#00afaf', ctermfg = 37 })
            vim.api.nvim_set_hl(0, 'TenonGaugeBarCritical', { fg = '#ff7964', ctermfg = 9 })
            "#,
        )
        .exec();

    LazyLock::force(&GLOBAL_EXECUTION_HANDLER);

    Ok(create_lua_module())
}

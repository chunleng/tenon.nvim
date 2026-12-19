use std::sync::{Arc, Mutex};

use crate::helpers::configure_agents;
use nvim_oxi::{
    Error as OxiError, Result as OxiResult,
    api::{self, opts::ExecAutocmdsOpts},
    mlua::{self, lua},
    tests::{TestFailure, TestTerminator},
};
use tenon_nvim::test_exports::chat::{
    PendingAction,
    ask_question::{Question, QuestionResult},
};
use tenon_nvim::test_exports::ui::{
    BasicWidget, ChatWindow, NvimBuffer, NvimBufferOption, get_chat_window,
};

/// Height of the (single) window showing `buffer`, including the winbar row
/// if the session metadata renderer has set one.
fn window_height(bufnr: i32) -> OxiResult<u32> {
    lua()
        .load(format!(
            "return vim.api.nvim_win_get_height(vim.fn.win_findbuf({bufnr})[1])"
        ))
        .eval::<u32>()
        .map_err(OxiError::Mlua)
}

fn focus_window_showing(bufnr: i32) -> OxiResult<()> {
    lua()
        .load(format!(
            "vim.api.nvim_set_current_win(vim.fn.win_findbuf({bufnr})[1])"
        ))
        .exec()
        .map_err(OxiError::Mlua)
}

/// Pushing a widget on the chat input panel must size the window to the
/// widget's content and keep resizing while the user types. Otherwise
/// stacked inputs (questions, free text answers) appear at the height of the
/// buffer previously shown in the window.
#[nvim_oxi::test(cmd = "set lines=100 columns=100")]
fn pushing_input_widget_resizes_window_to_content() -> OxiResult<()> {
    configure_agents(serde_json::json!({
        "definitions": {"chat": {"model": {"id": "fast"}}}
    }));

    let mut chat_window = ChatWindow::new();
    chat_window.open()?;

    let mut buffer = NvimBuffer::new(NvimBufferOption::default())?;
    let content_lines: Vec<String> = (1..=12).map(|line| format!("answer line {line}")).collect();
    buffer.inner.set_lines(0.., false, content_lines)?;

    let session = chat_window.loaded_chat_session.read().unwrap();
    // Same pointer-based key the question loop and load_chat use to address
    // this chat's widget stack.
    let chat_key = format!("{:p}", std::sync::Arc::as_ptr(&*session));
    drop(session);

    chat_window.push_input_widget(&chat_key, Box::new(BasicWidget::new(buffer.clone())))?;

    let height = window_height(buffer.inner.handle())?;
    assert!(
        (12..=13).contains(&height),
        "window should size to the 12 pushed content lines (+ optional winbar), got {height}"
    );

    // Simulate typing two more lines: the TextChangedI autocmd must resize
    // the window while the user types.
    buffer.inner.set_lines(
        12..,
        false,
        vec!["more 13".to_string(), "more 14".to_string()],
    )?;
    focus_window_showing(buffer.inner.handle())?;
    api::exec_autocmds(
        ["TextChangedI"],
        &ExecAutocmdsOpts::builder()
            .buffer(buffer.inner.clone())
            .build(),
    )?;
    let height = window_height(buffer.inner.handle())?;
    assert!(
        (14..=15).contains(&height),
        "window should resize to the 14 typed content lines (+ optional winbar), got {height}"
    );
    Ok(())
}

fn question_text() -> String {
    (1..=8)
        .map(|line| format!("question line {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Queues a free-form question (no options) on the session's pending action
/// channel, as the ask_question tool does. The question loop must then push
/// the free text input widget through the shared input push path, which
/// registers the height autocmds on the widget's buffer.
fn push_free_form_question() -> OxiResult<()> {
    configure_agents(serde_json::json!({
        "definitions": {"chat": {"model": {"id": "fast"}}}
    }));

    let chat_window = get_chat_window();
    let mut chat_window = chat_window.lock().unwrap();
    chat_window.open()?;

    let session = chat_window.loaded_chat_session.read().unwrap().clone();
    let session = session.read().unwrap();
    let (response_tx, _response_rx) = tokio::sync::oneshot::channel::<QuestionResult>();
    session
        .pending_actions_channel
        .push(PendingAction::Question(Question {
            question: question_text(),
            open_ended_text: None,
            // No options: the loop must push a free text input directly.
            options: Vec::new(),
            response_tx: Arc::new(Mutex::new(Some(response_tx))),
        }));
    Ok(())
}

/// A free-form question's input window must grow while the user types. The
/// question loop pushes the input widget, so the push must register the
/// height autocmds on the pushed widget's buffer; without them the window
/// keeps the height from when the input was pushed and only ever shows the
/// title and one empty line.
#[nvim_oxi::test(cmd = "set lines=100 columns=100")]
fn free_form_question_input_resizes_while_typing(terminator: TestTerminator) {
    let lua = lua();
    let terminator = Arc::new(terminator);

    if let Err(err) = push_free_form_question() {
        terminator.terminate::<String>(Err(TestFailure::Error(format!("{err:?}"))));
        return;
    }

    let check = lua
        .create_function(move |lua, ()| -> Result<(), mlua::Error> {
            // Newest buffer = the free text input the question loop pushed.
            let bufnr: i32 = lua
                .load("return vim.api.nvim_list_bufs()[#vim.api.nvim_list_bufs()]")
                .eval()?;
            let winid: Option<i64> = lua
                .load(format!("return vim.fn.win_findbuf({bufnr})[1]"))
                .eval()?;
            let Some(winid) = winid else {
                return Err(mlua::Error::runtime(
                    "WINDOW_NOT_READY: question input not pushed yet",
                ));
            };

            // The widget renders 10 lines: 8 title lines, separator, empty input line.
            let line_count: i64 = lua
                .load(format!("return vim.api.nvim_buf_line_count({bufnr})"))
                .eval()?;
            if line_count != 10 {
                return Err(mlua::Error::runtime(format!(
                    "expected 10 rendered widget lines, got {line_count}"
                )));
            }
            let height: i64 = lua
                .load(format!("return vim.api.nvim_win_get_height({winid})"))
                .eval()?;
            if !(10..=11).contains(&height) {
                return Err(mlua::Error::runtime(format!(
                    "window should size to the 10 widget lines (+ optional winbar), got {height}"
                )));
            }

            // Simulate the user typing two more input lines.
            lua.load(format!(
                "vim.api.nvim_buf_set_lines({bufnr}, {line_count}, {line_count}, false, {{'answer 11', 'answer 12'}})"
            ))
            .exec()?;
            lua.load(format!(
                "vim.api.nvim_exec_autocmds('TextChangedI', {{buffer = {bufnr}}})"
            ))
            .exec()?;
            let height: i64 = lua
                .load(format!("return vim.api.nvim_win_get_height({winid})"))
                .eval()?;
            if !(12..=13).contains(&height) {
                return Err(mlua::Error::runtime(format!(
                    "window should grow to the 12 typed lines (+ optional winbar), got {height}"
                )));
            }
            Ok(())
        })
        .unwrap();
    let pass = lua
        .create_function({
            let terminator = Arc::clone(&terminator);
            move |_, ()| {
                terminator.terminate::<()>(Ok(()));
                Ok(())
            }
        })
        .unwrap();
    let fail = lua
        .create_function({
            let terminator = Arc::clone(&terminator);
            move |_, message: String| {
                terminator.terminate::<String>(Err(TestFailure::Error(message)));
                Ok(())
            }
        })
        .unwrap();

    lua.globals().set("tenon_test_check", check).unwrap();
    lua.globals().set("tenon_test_pass", pass).unwrap();
    lua.globals().set("tenon_test_fail", fail).unwrap();

    // The question loop pushes the widget from a background thread onto the
    // main thread; poll for it, then run the check once it is displayed.
    lua.load(
        r#"
        local attempts = 0
        local function run()
            local ok, err = pcall(tenon_test_check)
            if ok then
                tenon_test_pass()
            elseif tostring(err):find("WINDOW_NOT_READY") and attempts < 50 then
                attempts = attempts + 1
                vim.defer_fn(run, 100)
            else
                tenon_test_fail("question input window check failed: " .. tostring(err))
            end
        end
        vim.defer_fn(run, 200)
        "#,
    )
    .exec()
    .unwrap();
}

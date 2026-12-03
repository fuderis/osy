use crate::{prelude::*, utils};

use anylm::api::Message;
use chrono::Local;
use osy_share::{HandleQuery, ListQuery, SessionId, SessionMetadata};
use rigging::{
    Stylize,
    style::Align,
    widgets::{Confirm, Print},
};

/// API: Handles interactive chat with assistant.
pub async fn handle_chat(
    uid: u64,
    sid: Option<SessionId>,
    skill_scope: Option<String>,
) -> Result<()> {
    if uid == 0 {
        return handle_new_chat(uid, skill_scope).await;
    }

    let port = Config::get().server.port;
    let base_url = format!("http://127.0.0.1:{port}");
    let client = Client::tcp();

    let (target_sid, is_fresh_session) = if let Some(session_id) = sid {
        (session_id, false)
    } else if let Some(selected_sid) = utils::select_session(&client, &base_url, uid).await? {
        (selected_sid, false)
    } else {
        (SessionId::new(uid), true)
    };

    run_chat_session(target_sid, is_fresh_session, skill_scope).await
}

/// API: Starts a new interactive chat session.
pub async fn handle_new_chat(uid: u64, skill_scope: Option<String>) -> Result<()> {
    let sid = SessionId::new(uid);
    run_chat_session(sid, true, skill_scope).await
}

/// API: Interactively removes user sessions.
pub async fn handle_chat_remove(uid: u64, sid: Option<SessionId>) -> Result<()> {
    let port = Config::get().server.port;
    let base_url = format!("http://127.0.0.1:{port}");
    let client = Client::tcp();

    if let Some(target_sid) = sid {
        remove_single_session(&client, &base_url, target_sid).await?;
        return Ok(());
    }

    loop {
        let sessions_url = format!("{base_url}/users/{uid}/sessions");
        let sessions_query = ListQuery { count: None };

        let sessions = client
            .post(&sessions_url)
            .json(&sessions_query)
            .send()
            .await?
            .json::<Vec<SessionMetadata>>()
            .await
            .unwrap_or_default();

        if sessions.is_empty() {
            Print::h2("No sessions found.").render().await?;
            break;
        }

        let mut items = Vec::with_capacity(sessions.len() + 1);
        items.push("Remove all sessions".to_string());

        for s in &sessions {
            let label = if let Some(t) = &s.title {
                format!("[{}] {t}", s.session_id)
            } else {
                s.session_id.to_string()
            };
            items.push(label);
        }

        let Some(selected_idx) = utils::select_widget("Select a session to remove:", items)
            .render()
            .await?
        else {
            // user canceled (Esc / None) -> exit loop
            break;
        };

        if selected_idx == 0 {
            if !confirm_action("Remove ALL sessions?", false).await? {
                continue;
            }

            let total = sessions.len();
            let mut removed = 0usize;

            for s in &sessions {
                if remove_single_session(&client, &base_url, s.session_id).await? {
                    removed += 1;
                }
            }

            Print::success(format!("Removed {removed} of {total} sessions."))
                .margin_bottom(1)
                .render()
                .await?;
            continue;
        }

        if let Some(selected) = sessions.get(selected_idx - 1) {
            let prompt = match &selected.title {
                Some(title) => format!("Remove session [{}] \"{title}\"?", selected.session_id),
                None => format!("Remove session {}?", selected.session_id),
            };

            if !confirm_action(&prompt, true).await? {
                continue;
            }

            if remove_single_session(&client, &base_url, selected.session_id).await? {
                Print::success(format!("Session {} removed.", selected.session_id))
                    .margin_top(1)
                    .render()
                    .await?;
            }
        }
    }

    Ok(())
}

/// Runs an initialized chat session loop and flushes state on exit.
async fn run_chat_session(
    sid: SessionId,
    is_fresh_session: bool,
    skill_scope: Option<String>,
) -> Result<()> {
    let port = Config::get().server.port;
    let base_url = format!("http://127.0.0.1:{port}");
    let client = Client::tcp();
    let session_id = State::from(sid);

    // init session handling
    utils::init_session(
        &client,
        &base_url,
        session_id.get_cloned(),
        !is_fresh_session,
    )
    .await?;

    let run_loop = async {
        loop {
            let cfg = Config::get();
            let alt_color = cfg.theme.alt_color();
            let brand_color = cfg.theme.brand_color();

            let trimmed = match utils::render_input(&client, base_url.clone(), &session_id).await {
                Ok(input) => input,
                Err(e) if e.to_string() == "exit" => break,
                Err(e) => return Err(e),
            };

            // prepare query request payload and UI metadata
            let sid = session_id.lock().await.clone();
            let timestamp = Local::now().format("%a %I:%M %p").to_string();
            let user_msg = trimmed.clone();
            let query_msg = Message::user(vec![trimmed.into()]);

            // render user message
            utils::text_widget("")
                .title(format!(" {timestamp} ").with(brand_color), Align::TopLeft)
                .border_color(alt_color)
                .margin_bottom(0)
                .handler(move |mut ctx| async move {
                    *ctx.state = user_msg;
                    ctx.sync();
                    ctx.finish();
                })
                .render()
                .await?;

            // determine query endpoint based on skill_scope
            let query_url = match &skill_scope {
                Some(skill) => format!("{base_url}/sessions/{sid}/skills/{skill}/query"),
                None => format!("{base_url}/sessions/{sid}/query"),
            };

            warn!("{query_url}");

            // render response message
            utils::render_response(
                query_url,
                HandleQuery {
                    current_path: std::env::current_dir().ok(),
                    message: query_msg,
                },
            )
            .await?;
        }

        Ok::<(), DynError>(())
    };

    let res = run_loop.await;

    // flush backend state and finalize active chat session cleanly
    Print::h1("Flushing database and closing session...")
        .render()
        .await?;
    let final_sid = session_id.lock().await.clone();
    let finish_url = format!("http://127.0.0.1:{port}/sessions/{final_sid}/finish");

    if let Err(e) = Client::tcp().post(&finish_url).send().await {
        Print::error(format!("Failed to finish session: {e}"))
            .margin_top(1)
            .render()
            .await?;
    } else {
        Print::success("Session closed successfully.")
            .margin_top(1)
            .render()
            .await?;
    }

    res
}

/// Removes a single session by ID.
async fn remove_single_session(client: &Client, base_url: &str, sid: SessionId) -> Result<bool> {
    let delete_url = format!("{base_url}/sessions/{sid}/remove");

    match client.post(&delete_url).send().await {
        Ok(res) if res.status().is_success() => Ok(true),
        Ok(res) => {
            Print::error(format!("Failed to remove session {sid}: {}", res.status()))
                .margin_top(1)
                .render()
                .await?;
            Ok(false)
        }
        Err(e) => {
            Print::error(format!("Failed to remove session {sid}: {e}"))
                .margin_top(1)
                .render()
                .await?;
            Ok(false)
        }
    }
}

/// Prompts user for confirmation with default value.
async fn confirm_action(prompt: &str, default: bool) -> Result<bool> {
    let confirmed = utils::confirm_widget(prompt)
        .default(if default { Confirm::Yes } else { Confirm::No })
        .render()
        .await?
        .map(|r| !matches!(r, Confirm::No))
        .unwrap_or(false);
    Ok(confirmed)
}

use crate::prelude::*;

use osy_share::{
    ClearQuery, CompactQuery, CompactResult, FactProbe, ListQuery, NoteQuery, NotesView,
    PromptData, RemoveQuery, RenameQuery, ScopeQuery, SearchQuery, SessionId, SetQuery, UserFact,
};
use rigging::{Stylize, style::Align};

#[derive(serde::Deserialize)]
struct CloneResponse {
    id: SessionId,
}

/// Helper for safe string truncation (UTF-8 / Cyrillic aware).
pub fn truncate(s: &str, max_len: usize) -> String {
    let char_count = s.chars().count();
    if char_count > max_len {
        let truncated: String = s.chars().take(max_len).collect();
        format!("\"{truncated}...\"")
    } else {
        format!("\"{s}\"")
    }
}

/// Parses a note reference: `3` (a session note) or `g3` (a global one); `-g` makes any ID global.
fn parse_note_ref(payload: &str, global: bool) -> Option<(u16, bool)> {
    let text = payload.trim();
    match text.strip_prefix(['g', 'G']) {
        Some(rest) => rest.trim().parse().ok().map(|id| (id, true)),
        None => text.parse().ok().map(|id| (id, global)),
    }
}

/// Renders a message in the interactive text widget.
pub async fn render_msg(msg: impl Into<String>) -> Result<()> {
    let msg = msg.into();
    super::text_widget("")
        .handler(move |mut ctx| async move {
            *ctx.state = msg;
            ctx.finish();
        })
        .render()
        .await?;

    Ok(())
}

/// Generic helper to perform POST requests and handle HTTP/network errors consistently.
async fn send_post<T: serde::Serialize>(
    client: &Client,
    url: &str,
    json: Option<&T>,
) -> StdResult<pearce::ClientResponse, String> {
    let mut req = client.post(url);
    if let Some(body) = json {
        req = req.json(body);
    }
    match req.send().await {
        Ok(res) => {
            let status = res.status();
            if status.is_success() {
                Ok(res)
            } else {
                let err_body = res.text().await.unwrap_or_default();
                if err_body.trim().is_empty() {
                    Err(format!("Server returned status code: {status}"))
                } else {
                    Err(format!("Error [{status}]: {err_body}"))
                }
            }
        }
        Err(e) => Err(format!("Network/Transport error: {e}")),
    }
}

/// Renders CLI input widget.
pub async fn render_input(
    client: &Client,
    base_url: String,
    session_id: &State<SessionId>,
) -> Result<String> {
    loop {
        let cfg = Config::get();
        let brand_color = cfg.theme.brand_color();
        let alt_color = cfg.theme.alt_color();
        let base_url = base_url.clone();

        // capture multiline user input from interactive terminal widget
        let Some(user_query) = super::input_widget()
            .placeholder("Enter instructions...".with(alt_color))
            .title(" Prompt ".bold().with(brand_color), Align::TopLeft)
            .title(
                format!(" {} ", cfg.llm.completions.model)
                    .bold()
                    .with(brand_color),
                Align::BottomLeft,
            )
            .title(
                " [Alt+Enter] Submit ".bold().with(alt_color),
                Align::BottomRight,
            )
            .use_buffer(0, Some(100))
            .max_height(super::INPUT_MAX_HEIGHT)
            .multiline(true)
            .render()
            .await?
        else {
            continue;
        };

        let trimmed = user_query.trim();
        if trimmed.is_empty() {
            continue;
        }

        // evaluate and dispatch slash command instructions
        if trimmed.starts_with('/') {
            let args: Vec<&str> = trimmed.split_whitespace().collect();
            let raw_cmd = args[0].trim_start_matches('/').to_lowercase();

            // flags `-g|--global` and `-f|--full` belong to these commands only: in the text of
            // `/remember`, `/rename` or `/prompt set` they are ordinary words
            let takes_flags = matches!(
                raw_cmd.as_str(),
                "notes" | "note" | "pin" | "unpin" | "clear" | "clean" | "compact"
            );
            let is_flag =
                |a: &str, short: &str, long: &str| takes_flags && (a == short || a == long);
            let is_global = args[1..].iter().any(|&a| is_flag(a, "-g", "--global"));
            let is_full = args[1..].iter().any(|&a| is_flag(a, "-f", "--full"));
            let clean_args: Vec<&str> = args[1..]
                .iter()
                .copied()
                .filter(|&a| !is_flag(a, "-g", "--global") && !is_flag(a, "-f", "--full"))
                .collect();

            // normalize command/sub-command and separate payload
            let (cmd, sub_cmd, payload) = match raw_cmd.as_str() {
                "remember" => ("facts".to_string(), "set".to_string(), clean_args.join(" ")),
                "forget" => (
                    "facts".to_string(),
                    "remove".to_string(),
                    clean_args.join(" "),
                ),
                "pin" => ("notes".to_string(), "pin".to_string(), clean_args.join(" ")),
                "unpin" => (
                    "notes".to_string(),
                    "unpin".to_string(),
                    clean_args.join(" "),
                ),
                _ => {
                    let sub = clean_args
                        .first()
                        .map(|s| s.to_lowercase())
                        .unwrap_or_default();
                    let p = if clean_args.len() > 1 {
                        clean_args[1..].join(" ")
                    } else {
                        String::new()
                    };
                    (raw_cmd, sub, p)
                }
            };

            // payload for single commands
            let top_payload = clean_args.join(" ");

            let sid = session_id.lock().await.clone();

            match cmd.as_str() {
                "exit" | "quit" => return Err("exit".into()),

                "help" => {
                    let cmds = [
                        ("help", "Show this help message."),
                        ("new", "Start a new clear session."),
                        (
                            "clear [-f|--full]",
                            "Clear chat history (-f: and the session notes).",
                        ),
                        (
                            "compact [n] [-f|--full]",
                            "Delete old messages, keep the last n pairs (default: preserve_pairs).",
                        ),
                        ("clone", "Clone the current session."),
                        ("rename <name>", "Rename current session."),
                        ("remove", "Remove/delete current session."),
                        (
                            "prompt",
                            "Edit your custom prompt (sent with every request).",
                        ),
                        (
                            "prompt show | set <text> | clear",
                            "Show / set / remove it.",
                        ),
                        ("facts list [count]", "List stored facts."),
                        ("facts add <fact>", "Save a new fact (alias: /remember)."),
                        ("facts search <query>", "Search stored facts."),
                        (
                            "facts probe <query>",
                            "Search with scores (tune thresholds).",
                        ),
                        ("facts reindex", "Re-embed all facts (after model change)."),
                        ("facts remove <id>", "Remove fact by ID (alias: /forget)."),
                        ("facts clear", "Purge all facts."),
                        ("notes list", "Show the session notes and the global pins."),
                        (
                            "notes pin <id> [-g|--global]",
                            "Pin a note (the model cannot drop it); -g: for all sessions.",
                        ),
                        (
                            "notes unpin <id|gN>",
                            "Unpin a note (a global one returns to this session).",
                        ),
                        ("notes remove <id|gN>", "Remove a note (pinned too)."),
                        ("notes promote <id>", "Turn a note into a long-term fact."),
                        (
                            "notes clear [-g]",
                            "Clear the session notes (-g: the global pins).",
                        ),
                        ("exit", "Exit the application."),
                    ];

                    let max_len = cmds.iter().map(|(c, _)| c.len()).max().unwrap_or(0) + 2;
                    let formatted_cmds: Vec<String> = cmds
                        .into_iter()
                        .map(|(c, desc)| {
                            format!(
                                "  {}{}{}",
                                "/".with(alt_color),
                                format!("{:<width$}", c, width = max_len).with(alt_color),
                                desc,
                            )
                        })
                        .collect();

                    let help_text = format!(
                        "{}\n{}",
                        "Available Commands:".bold().with(brand_color),
                        formatted_cmds
                            .join("\n")
                            .replace('<', "&lt;")
                            .replace('>', "&gt;")
                    );

                    render_msg(help_text).await?;
                    continue;
                }

                // memory facts
                "facts" | "fact" => match sub_cmd.as_str() {
                    "list" => {
                        let count = payload.parse::<usize>().ok().or(Some(20));
                        let endpoint = format!("{base_url}/users/{}/facts/list", sid.user_id);

                        let content =
                            match send_post(client, &endpoint, Some(&ListQuery { count })).await {
                                Ok(res) => match res.json::<Vec<UserFact>>().await {
                                    Ok(facts) if facts.is_empty() => {
                                        "No stored facts found.".to_string()
                                    }
                                    Ok(facts) => format!(
                                        "Stored facts:\n{}",
                                        facts
                                            .iter()
                                            .map(|f| format!("* [`{}`] {}", f.id, f.text))
                                            .collect::<Vec<_>>()
                                            .join("\n")
                                    ),
                                    Err(e) => format!("Failed to parse JSON response: {e}"),
                                },
                                Err(err) => err,
                            };

                        render_msg(content).await?;
                        continue;
                    }

                    "set" | "add" => {
                        if payload.is_empty() {
                            render_msg("Usage: /facts set <text>").await?;
                            continue;
                        }
                        let endpoint = format!("{base_url}/users/{}/facts/set", sid.user_id);
                        let query = SetQuery {
                            id: None,
                            text: payload.clone(),
                        };

                        let msg = match send_post(client, &endpoint, Some(&query)).await {
                            Ok(res) => match res.json::<UserFact>().await {
                                Ok(fact) => format!(
                                    "Saved to global memory: [{}] {}",
                                    fact.id,
                                    truncate(&fact.text, 40)
                                ),
                                Err(_) => {
                                    format!("Saved to global memory: {}", truncate(&payload, 40))
                                }
                            },
                            Err(err) => err,
                        };

                        render_msg(msg).await?;
                        continue;
                    }

                    "remove" | "delete" => {
                        let fact_id: u64 = match payload.trim().parse() {
                            Ok(id) => id,
                            Err(_) => {
                                render_msg("Usage: /facts remove <id> (numeric u64 ID required)")
                                    .await?;
                                continue;
                            }
                        };
                        let endpoint = format!("{base_url}/users/{}/facts/remove", sid.user_id);

                        let msg =
                            match send_post(client, &endpoint, Some(&RemoveQuery { id: fact_id }))
                                .await
                            {
                                Ok(_) => format!("Removed fact `{fact_id}`."),
                                Err(err) => err,
                            };

                        render_msg(msg).await?;
                        continue;
                    }

                    "search" | "find" => {
                        if payload.is_empty() {
                            render_msg("Usage: /facts search <query>").await?;
                            continue;
                        }
                        let endpoint = format!("{base_url}/users/{}/facts/search", sid.user_id);
                        let query = SearchQuery {
                            query: payload,
                            limit: None,
                        };

                        let content = match send_post(client, &endpoint, Some(&query)).await {
                            Ok(res) => {
                                let body = res.text().await.unwrap_or_default();
                                if let Ok(facts) = json::from_str::<Vec<UserFact>>(&body) {
                                    if facts.is_empty() {
                                        "No matching facts found.".to_string()
                                    } else {
                                        format!(
                                            "Found facts:\n{}",
                                            facts
                                                .iter()
                                                .map(|f| format!("* [`{}`]: {}", f.id, f.text))
                                                .collect::<Vec<_>>()
                                                .join("\n")
                                        )
                                    }
                                } else if let Ok(facts) = json::from_str::<Vec<String>>(&body) {
                                    if facts.is_empty() {
                                        "No matching facts found.".to_string()
                                    } else {
                                        format!(
                                            "Found facts:\n{}",
                                            facts
                                                .iter()
                                                .map(|f| format!("* [`{f}`]"))
                                                .collect::<Vec<_>>()
                                                .join("\n")
                                        )
                                    }
                                } else {
                                    format!("Failed to parse JSON response: {body}")
                                }
                            }
                            Err(err) => err,
                        };

                        render_msg(content).await?;
                        continue;
                    }

                    "probe" => {
                        if payload.is_empty() {
                            render_msg("Usage: /facts probe <query>").await?;
                            continue;
                        }
                        let endpoint = format!("{base_url}/users/{}/facts/probe", sid.user_id);
                        let query = SearchQuery {
                            query: payload,
                            limit: Some(10),
                        };

                        let content = match send_post(client, &endpoint, Some(&query)).await {
                            Ok(res) => match res.json::<Vec<FactProbe>>().await {
                                Ok(hits) if hits.is_empty() => "Nothing found.".to_string(),
                                Ok(hits) => format!(
                                    "Hits (no thresholds; sim = cosine, lex = word match):\n{}",
                                    hits.iter()
                                        .map(|h| format!(
                                            "* score {:.2} | sim {} | lex {:.2} | [`{}`] {}",
                                            h.score,
                                            h.similarity
                                                .map(|s| format!("{s:.2}"))
                                                .unwrap_or_else(|| "-".into()),
                                            h.lexical,
                                            h.id,
                                            h.text
                                        ))
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                ),
                                Err(e) => format!("Failed to parse JSON response: {e}"),
                            },
                            Err(err) => err,
                        };

                        render_msg(content).await?;
                        continue;
                    }

                    "reindex" => {
                        let endpoint = format!("{base_url}/users/{}/facts/reindex", sid.user_id);
                        let msg = match send_post::<()>(client, &endpoint, None).await {
                            Ok(res) => res.text().await.unwrap_or_default(),
                            Err(err) => err,
                        };

                        render_msg(msg).await?;
                        continue;
                    }

                    "clear" | "clean" => {
                        let endpoint = format!("{base_url}/users/{}/facts/clear", sid.user_id);
                        let msg = match send_post::<()>(client, &endpoint, None).await {
                            Ok(_) => "All global facts cleared.".to_string(),
                            Err(err) => err,
                        };

                        render_msg(msg).await?;
                        continue;
                    }

                    _ => {
                        render_msg(
                            "Unknown facts subcommand. Available: list, add, remove, search, probe, reindex, clear",
                        )
                        .await?;
                        continue;
                    }
                },

                // the model's notebook + the user's pins (transparent: the user sees and edits everything)
                "notes" | "note" => {
                    let prefix = format!("{base_url}/sessions/{sid}/notes");
                    let list_url = format!("{prefix}/list");

                    let msg = match sub_cmd.as_str() {
                        "list" | "" => match send_post::<()>(client, &list_url, None).await {
                            Ok(res) => match res.json::<NotesView>().await {
                                Ok(view) if view.session.is_empty() && view.global.is_empty() => {
                                    "No stored notes found.".to_string()
                                }
                                Ok(view) => {
                                    let mut out = String::new();
                                    if !view.global.is_empty() {
                                        out.push_str("Pinned globally (all sessions):\n");
                                        for n in &view.global {
                                            out.push_str(&format!("* [`g{}`] {}\n", n.id, n.text));
                                        }
                                    }
                                    if !view.session.is_empty() {
                                        if !out.is_empty() {
                                            out.push('\n');
                                        }
                                        out.push_str("Session notes:\n");
                                        for n in &view.session {
                                            let pin = if n.pinned { "`[pinned]` " } else { "" };
                                            out.push_str(&format!(
                                                "* [`{}`] {pin}{}\n",
                                                n.id, n.text
                                            ));
                                        }
                                    }
                                    out
                                }
                                Err(e) => format!("Failed to parse JSON response: {e}"),
                            },
                            Err(err) => err,
                        },

                        "pin" | "unpin" | "remove" | "delete" => {
                            let Some((id, global)) = parse_note_ref(&payload, is_global) else {
                                let usage = match sub_cmd.as_str() {
                                    "pin" => "Usage: /notes pin <id> [-g|--global]",
                                    "unpin" => "Usage: /notes unpin <id> (or gN for a global note)",
                                    _ => "Usage: /notes remove <id> (or gN for a global note)",
                                };
                                render_msg(usage).await?;
                                continue;
                            };

                            let action = match sub_cmd.as_str() {
                                "pin" => "pin",
                                "unpin" => "unpin",
                                _ => "remove",
                            };
                            let endpoint = format!("{prefix}/{action}");

                            match send_post(client, &endpoint, Some(&NoteQuery { id, global })).await
                            {
                                Ok(res) => match action {
                                    "remove" => {
                                        let g = if global { "g" } else { "" };
                                        format!("Removed note `{g}{id}`.")
                                    }
                                    _ => res.text().await.unwrap_or_default(),
                                },
                                Err(err) => err,
                            }
                        }

                        // note -> long-term fact (and the note is removed)
                        "promote" => match payload.trim().parse::<u16>() {
                            Ok(note_id) => {
                                let view = match send_post::<()>(client, &list_url, None).await {
                                    Ok(res) => res.json::<NotesView>().await.unwrap_or_default(),
                                    Err(err) => {
                                        render_msg(err).await?;
                                        continue;
                                    }
                                };

                                match view.session.into_iter().find(|n| n.id == note_id) {
                                    None => format!("Note `{note_id}` not found."),
                                    Some(note) => {
                                        let fact_url =
                                            format!("{base_url}/users/{}/facts/set", sid.user_id);
                                        let query = SetQuery {
                                            id: None,
                                            text: note.text.clone(),
                                        };

                                        match send_post(client, &fact_url, Some(&query)).await {
                                            Ok(_) => {
                                                let _ = send_post(
                                                    client,
                                                    &format!("{prefix}/remove"),
                                                    Some(&NoteQuery {
                                                        id: note_id,
                                                        global: false,
                                                    }),
                                                )
                                                .await;
                                                format!(
                                                    "Note `{note_id}` saved as a fact: {}",
                                                    truncate(&note.text, 40)
                                                )
                                            }
                                            Err(err) => err,
                                        }
                                    }
                                }
                            }
                            Err(_) => "Usage: /notes promote <id>".to_string(),
                        },

                        "clear" | "clean" => {
                            let endpoint = format!("{prefix}/clear");
                            match send_post(
                                client,
                                &endpoint,
                                Some(&ScopeQuery { global: is_global }),
                            )
                            .await
                            {
                                Ok(_) if is_global => "Global pinned notes cleared.".to_string(),
                                Ok(_) => "Session notes cleared.".to_string(),
                                Err(err) => err,
                            }
                        }

                        _ => "Unknown notes subcommand. Available: list, pin, unpin, remove, promote, clear"
                            .to_string(),
                    };

                    render_msg(msg).await?;
                    continue;
                }

                // the user's custom prompt: stored in the database, added to every request
                "prompt" => {
                    let get_url = format!("{base_url}/users/{}/prompt/get", sid.user_id);
                    let set_url = format!("{base_url}/users/{}/prompt/set", sid.user_id);

                    let current = async {
                        match send_post::<()>(client, &get_url, None).await {
                            Ok(res) => res
                                .json::<PromptData>()
                                .await
                                .map(|p| p.text)
                                .map_err(|e| format!("Failed to parse JSON response: {e}")),
                            Err(err) => Err(err),
                        }
                    };

                    let msg = match sub_cmd.as_str() {
                        "show" => match current.await {
                            Ok(text) if text.trim().is_empty() => {
                                "No custom prompt. Use /prompt to write one.".to_string()
                            }
                            Ok(text) => format!("Custom prompt:\n{text}"),
                            Err(err) => err,
                        },

                        "set" => {
                            if payload.trim().is_empty() {
                                "Usage: /prompt set <text> (or just /prompt to open the editor)"
                                    .to_string()
                            } else {
                                match send_post(
                                    client,
                                    &set_url,
                                    Some(&PromptData {
                                        text: payload.clone(),
                                    }),
                                )
                                .await
                                {
                                    Ok(_) => "Custom prompt saved.".to_string(),
                                    Err(err) => err,
                                }
                            }
                        }

                        "clear" | "clean" | "remove" => {
                            match send_post(client, &set_url, Some(&PromptData::default())).await {
                                Ok(_) => "Custom prompt removed.".to_string(),
                                Err(err) => err,
                            }
                        }

                        // the editor, pre-filled with the current prompt
                        "" | "edit" => {
                            let current = match current.await {
                                Ok(text) => text,
                                Err(err) => {
                                    render_msg(err).await?;
                                    continue;
                                }
                            };

                            let edited = super::input_widget()
                                .title(" Custom prompt ".bold().with(brand_color), Align::TopLeft)
                                .title(
                                    " [Alt+Enter] Save | [Esc] Cancel "
                                        .bold()
                                        .with(alt_color),
                                    Align::BottomRight,
                                )
                                .max_height(super::INPUT_MAX_HEIGHT)
                                .multiline(true)
                                .default_val(current)
                                .render()
                                .await?;

                            match edited {
                                None => "Cancelled: the prompt is unchanged.".to_string(),
                                Some(text) => {
                                    let query = PromptData { text };
                                    match send_post(client, &set_url, Some(&query)).await {
                                        Ok(_) if query.text.trim().is_empty() => {
                                            "Custom prompt removed.".to_string()
                                        }
                                        Ok(_) => "Custom prompt saved.".to_string(),
                                        Err(err) => err,
                                    }
                                }
                            }
                        }

                        _ => "Unknown prompt subcommand. Available: show, set, clear (or none to edit)"
                            .to_string(),
                    };

                    render_msg(msg).await?;
                    continue;
                }

                "new" => {
                    let new_sid = SessionId::new(sid.user_id);
                    *session_id.lock().await = new_sid.clone();

                    let endpoint = format!("{base_url}/sessions/{new_sid}/init");
                    let msg = match send_post(
                        client,
                        &endpoint,
                        Some(&super::session_info(new_sid.clone())),
                    )
                    .await
                    {
                        Ok(_) => format!("Started new session: `{new_sid}`."),
                        Err(err) => err,
                    };

                    render_msg(msg).await?;
                    continue;
                }

                "clone" | "duplicate" => {
                    let old_sid = session_id.lock().await.clone();
                    let endpoint = format!("{base_url}/sessions/{old_sid}/clone");

                    let msg = match send_post::<()>(client, &endpoint, None).await {
                        Ok(res) => match res.json::<CloneResponse>().await {
                            Ok(payload) => {
                                let new_sid = payload.id;
                                *session_id.lock().await = new_sid.clone();

                                let _ = send_post::<()>(
                                    client,
                                    &format!("{base_url}/sessions/{old_sid}/finish"),
                                    None,
                                )
                                .await;

                                format!("Cloned current context into new session: `{new_sid}`.")
                            }
                            Err(e) => format!("Failed to parse clone response JSON: {e}"),
                        },
                        Err(err) => err,
                    };

                    render_msg(msg).await?;
                    continue;
                }

                "rename" => {
                    if top_payload.is_empty() {
                        render_msg("Usage: /rename <new_name>").await?;
                        continue;
                    }

                    let endpoint = format!("{base_url}/sessions/{sid}/rename");
                    let query = RenameQuery {
                        name: top_payload.clone(),
                    };

                    let msg = match send_post(client, &endpoint, Some(&query)).await {
                        Ok(_) => format!("Session renamed to `{top_payload}`."),
                        Err(err) => err,
                    };

                    render_msg(msg).await?;
                    continue;
                }

                "remove" | "delete" => {
                    let endpoint = format!("{base_url}/sessions/{sid}/remove");

                    let msg = match send_post::<()>(client, &endpoint, None).await {
                        Ok(_) => format!("Session `{sid}` removed successfully."),
                        Err(err) => err,
                    };

                    render_msg(msg).await?;
                    return Err("exit".into());
                }

                "clear" | "clean" => {
                    let endpoint = format!("{base_url}/sessions/{sid}/clear");

                    let msg =
                        match send_post(client, &endpoint, Some(&ClearQuery { full: is_full }))
                            .await
                        {
                            Ok(_) if is_full => "History and session notes cleared.".to_string(),
                            Ok(_) => "History cleared successfully (notes are kept).".to_string(),
                            Err(err) => err,
                        };

                    render_msg(msg).await?;
                    continue;
                }

                // deletes old messages, the last pairs stay
                "compact" => {
                    let keep = match clean_args.first() {
                        None => None,
                        Some(arg) => match arg.parse::<usize>() {
                            Ok(n) => Some(n),
                            Err(_) => {
                                render_msg("Usage: /compact [pairs] [-f|--full]").await?;
                                continue;
                            }
                        },
                    };
                    let endpoint = format!("{base_url}/sessions/{sid}/compact");
                    let query = CompactQuery {
                        keep,
                        full: is_full,
                    };

                    let msg = match send_post(client, &endpoint, Some(&query)).await {
                        Ok(res) => match res.json::<CompactResult>().await {
                            Ok(r) => format!(
                                "Compacted: {} old pair(s) deleted, the last {} kept{}.",
                                r.removed,
                                r.kept,
                                if r.notes_cleared {
                                    ", session notes cleared"
                                } else {
                                    ""
                                }
                            ),
                            Err(e) => format!("Failed to parse JSON response: {e}"),
                        },
                        Err(err) => err,
                    };

                    render_msg(msg).await?;
                    continue;
                }

                cmd => {
                    render_msg(format!(
                        "Unknown command `{cmd}`. Print `/help` to see available commands list."
                    ))
                    .await?;
                    continue;
                }
            }
        }

        return Ok(trimmed.to_string());
    }
}

use crate::prelude::*;

use osy_share::{
    FactProbe, ListQuery, RemoveQuery, RenameQuery, SearchQuery, SessionId, SessionNote, SetQuery,
    UserFact, UserRule,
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
            let is_global = args.iter().any(|&a| a == "-g");

            let raw_cmd = args[0].trim_start_matches('/').to_lowercase();
            let clean_args: Vec<&str> = args[1..].iter().copied().filter(|&a| a != "-g").collect();

            // normalize command/sub-command and separate payload
            let (cmd, sub_cmd, payload) = match raw_cmd.as_str() {
                "remember" => ("facts".to_string(), "set".to_string(), clean_args.join(" ")),
                "forget" => (
                    "facts".to_string(),
                    "remove".to_string(),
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
                        ("clear", "Clear remote chat history."),
                        ("clone", "Clone the current session."),
                        ("rename <name>", "Rename current session."),
                        ("remove", "Remove/delete current session."),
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
                        (
                            "rules list [-g] [count]",
                            "List active rules (-g for global).",
                        ),
                        ("rules set [-g] <rule>", "Set dynamic behavior rule."),
                        ("rules remove [-g] <id>", "Remove specific rule by ID."),
                        ("rules clear [-g]", "Clear defined rules."),
                        ("notes list", "Show the model's notes of this session."),
                        ("notes remove <id>", "Remove a note by ID."),
                        ("notes promote <id>", "Turn a note into a long-term fact."),
                        ("notes clear", "Clear the session notes."),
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

                // memory rules
                "rules" | "rule" => {
                    let endpoint_prefix = if is_global {
                        format!("{base_url}/users/{}", sid.user_id)
                    } else {
                        format!("{base_url}/sessions/{sid}")
                    };
                    let scope_str = if is_global { "global" } else { "session" };

                    match sub_cmd.as_str() {
                        "list" => {
                            let count = clean_args
                                .get(1)
                                .and_then(|a| a.parse::<usize>().ok())
                                .or(Some(20));
                            let endpoint = format!("{endpoint_prefix}/rules/list");

                            let content = match send_post(
                                client,
                                &endpoint,
                                Some(&ListQuery { count }),
                            )
                            .await
                            {
                                Ok(res) => match res.json::<Vec<UserRule>>().await {
                                    Ok(rules) if rules.is_empty() => {
                                        format!("No active {scope_str} rules found.")
                                    }
                                    Ok(rules) => format!(
                                        "Active {scope_str} rules:\n{}",
                                        rules
                                            .iter()
                                            .map(|r| format!("* [`{}`] {}", r.id, r.text))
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
                                render_msg("Usage: /rules set [-g] <rule text>").await?;
                                continue;
                            }
                            let endpoint = format!("{endpoint_prefix}/rules/set");
                            let query = SetQuery {
                                id: None,
                                text: payload.clone(),
                            };

                            let msg = match send_post(client, &endpoint, Some(&query)).await {
                                Ok(res) => match res.json::<UserRule>().await {
                                    Ok(rule) => format!(
                                        "Applied {scope_str} rule [`{}`]: {}",
                                        rule.id,
                                        truncate(&rule.text, 40)
                                    ),
                                    Err(_) => format!(
                                        "Applied {scope_str} rule: {}",
                                        truncate(&payload, 40)
                                    ),
                                },
                                Err(err) => err,
                            };

                            render_msg(msg).await?;
                            continue;
                        }

                        "remove" | "delete" => {
                            let rule_id: u64 = match payload.trim().parse() {
                                Ok(id) => id,
                                Err(_) => {
                                    render_msg("Usage: /rules remove [-g] <id>").await?;
                                    continue;
                                }
                            };
                            let endpoint = format!("{endpoint_prefix}/rules/remove");

                            let msg = match send_post(
                                client,
                                &endpoint,
                                Some(&RemoveQuery { id: rule_id }),
                            )
                            .await
                            {
                                Ok(_) => format!("Removed {scope_str} rule `{rule_id}`."),
                                Err(err) => err,
                            };

                            render_msg(msg).await?;
                            continue;
                        }

                        "clear" | "clean" => {
                            let endpoint = format!("{endpoint_prefix}/rules/clear");
                            let msg = match send_post::<()>(client, &endpoint, None).await {
                                Ok(_) => format!("All {scope_str} rules cleared."),
                                Err(err) => err,
                            };

                            render_msg(msg).await?;
                            continue;
                        }

                        _ => {
                            render_msg(
                                "Unknown rules subcommand. Available: list, set, remove, clear",
                            )
                            .await?;
                            continue;
                        }
                    }
                }

                // the model's session notes (transparent: the user sees and edits them)
                "notes" | "note" => {
                    let list_url = format!("{base_url}/sessions/{sid}/notes/list");

                    let msg = match sub_cmd.as_str() {
                        "list" | "" => match send_post::<()>(client, &list_url, None).await {
                            Ok(res) => match res.json::<Vec<SessionNote>>().await {
                                Ok(notes) if notes.is_empty() => {
                                    "No notes in this session.".to_string()
                                }
                                Ok(notes) => format!(
                                    "Session notes:\n{}",
                                    notes
                                        .iter()
                                        .map(|n| format!("* [`{}`] {}", n.id, n.text))
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                ),
                                Err(e) => format!("Failed to parse JSON response: {e}"),
                            },
                            Err(err) => err,
                        },

                        "remove" | "delete" => match payload.trim().parse::<u64>() {
                            Ok(note_id) => {
                                let endpoint = format!("{base_url}/sessions/{sid}/notes/remove");
                                match send_post(
                                    client,
                                    &endpoint,
                                    Some(&RemoveQuery { id: note_id }),
                                )
                                .await
                                {
                                    Ok(_) => format!("Removed note `{note_id}`."),
                                    Err(err) => err,
                                }
                            }
                            Err(_) => "Usage: /notes remove <id>".to_string(),
                        },

                        // note -> long-term fact (and the note is removed)
                        "promote" => match payload.trim().parse::<u16>() {
                            Ok(note_id) => {
                                let notes = match send_post::<()>(client, &list_url, None).await {
                                    Ok(res) => {
                                        res.json::<Vec<SessionNote>>().await.unwrap_or_default()
                                    }
                                    Err(err) => {
                                        render_msg(err).await?;
                                        continue;
                                    }
                                };

                                match notes.into_iter().find(|n| n.id == note_id) {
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
                                                let remove_url = format!(
                                                    "{base_url}/sessions/{sid}/notes/remove"
                                                );
                                                let _ = send_post(
                                                    client,
                                                    &remove_url,
                                                    Some(&RemoveQuery { id: note_id as u64 }),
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
                            let endpoint = format!("{base_url}/sessions/{sid}/notes/clear");
                            match send_post::<()>(client, &endpoint, None).await {
                                Ok(_) => "Session notes cleared.".to_string(),
                                Err(err) => err,
                            }
                        }

                        _ => "Unknown notes subcommand. Available: list, remove, promote, clear"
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

                    let msg = match send_post::<()>(client, &endpoint, None).await {
                        Ok(_) => "History cleared successfully.".to_string(),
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

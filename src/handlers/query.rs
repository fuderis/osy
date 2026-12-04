use crate::{
    manager::Manager,
    prelude::*,
    tools::{self, Action, Builtin, UseSkill},
    user::{Session, UserState},
    utils::{self, Heal, Usage},
};

use anylm::{
    api::{Content, Message, Messages, Role, Visibility},
    completions::{Chunk, Completions},
};
use osy_share::{Dialog, Event, HandleQuery};
use rigging::widgets::Confirm;
use tokio::task::JoinSet;

/// Result of a tool that was not executed because of an `ask_user` in the same step.
const NOT_RUN: &str = "Not executed: ask_user was called in the same step. \
    Use the user's answer, then call this tool again if it is still needed.";

/// API: User query handler.
pub async fn handle_user_query(paths: Paths<SessionId>, query: Json<HandleQuery>) -> Response {
    let sid = paths.0;
    let HandleQuery {
        current_path,
        message,
    } = query.0;

    Response::ok().stream(
        move |tx| async move {
            let result = async {
                let session = Session::require(&sid)?;

                let preserve_pairs = Config::get().execution.preserve_pairs;
                let last_pairs = session.lock().await.read_last_pairs(preserve_pairs).await?;

                let mut messages = Messages::new();
                for (prev_user, prev_assistant) in last_pairs {
                    messages.add_message(prev_user);
                    messages.add_message(prev_assistant);
                }
                let messages = Arc::new(Mutex::new(messages));

                handle_query(
                    sid,
                    tx.clone(),
                    session,
                    messages,
                    message.clone(),
                    Some(message),
                    current_path,
                    0,
                    None,
                    Usage::new(),
                )
                .await
            }
            .await;

            if let Err(e) = result {
                error!("[handle_query{{sid={sid}}}] {e}");
                tx.send(Event::Error(e.to_string()).into()).await.ok();
            }
        },
        1024,
    )
}

/// Handles user query with direct parallel tool execution and self-healing.
///
/// Healing principles:
/// * LLM/transport errors are retried with a pause (counters protect from endless loops);
/// * errors of tools and skills become tool results, so the model fixes the call itself
///   and tasks that already succeeded are never executed twice;
/// * only when the plan itself cannot be produced the user is asked whether to retry.
#[async_recursion]
#[log(sid = %sid)]
async fn handle_query(
    sid: SessionId,
    tx: Sender<Bytes>,
    session: Arc<Mutex<Session>>,
    messages: Arc<Mutex<Messages>>,
    message: Message,
    root_user_msg: Option<Message>,
    current_path: Option<PathBuf>,
    iteration: usize,
    facts_cache: Option<String>,
    usage: Usage,
) -> Result<()> {
    info!("Processing the user query (iteration {iteration})...");

    let cfg = Config::get();
    let mut provider_options = cfg.llm.assist_options();
    let mut fallback_used = false;
    let exec_options = &cfg.execution;
    let ctx_options = &cfg.context;

    let max_iterations = exec_options.max_iterations.max(1);
    let token_limit = exec_options.max_tokens_per_turn;
    let over_budget = usage.exceeded(token_limit);
    // the last round is made without tools: the model must report what it has
    // (also when the token budget of the turn is used up)
    let last_round = (max_iterations > 1 && iteration + 1 >= max_iterations) || over_budget;

    // facts are searched once per user query (by the user's own words) and reused by control rounds
    let mut facts_cache = facts_cache;

    // loop repeats the CURRENT iteration in case of an error
    'iteration_loop: loop {
        // 1. Custom prompt, pinned & session notes, Session Dialog Map & RAG facts
        let mut session_guard = session.lock().await;
        let base_system_prompt = utils::system_prompt(&session_guard.info, &cfg);

        let preserve_pairs = Config::get().execution.preserve_pairs;
        let dialog_map_prompt = match session_guard
            .dialog_map(
                ctx_options.dialog_map_chars,
                ctx_options.dialog_map_turns,
                preserve_pairs,
            )
            .await
        {
            Ok(map) => map,
            Err(e) => {
                error!("[DialogMap] Failed to build session dialog map: {e}");
                String::new()
            }
        };

        let user_prompt = match session_guard.user_prompt().await {
            Ok(text) => build_user_prompt(&text),
            Err(e) => {
                error!("[Prompt] Failed to load the custom prompt: {e}");
                String::new()
            }
        };
        let global_notes_prompt = match session_guard.global_notes_prompt().await {
            Ok(block) => block,
            Err(e) => {
                error!("[Notes] Failed to load global notes: {e}");
                String::new()
            }
        };
        let notes_prompt = match session_guard.notes_prompt().await {
            Ok(block) => block,
            Err(e) => {
                error!("[Notes] Failed to load session notes: {e}");
                String::new()
            }
        };
        drop(session_guard);

        if facts_cache.is_none() {
            let root_text = root_user_msg
                .as_ref()
                .unwrap_or(&message)
                .extract_texts()
                .join("\n\n");
            facts_cache = Some(load_facts_prompt(sid, &root_text).await);
        }
        let facts_prompt = facts_cache.clone().unwrap_or_default();

        // 2. Preparing the context. Stable parts go first (better for provider prompt caching):
        //    1) [system] assistant prompt + skills + custom prompt + global pins + dialog map
        //    2) previous turn pair & steps of the current turn (WITHOUT old system blocks:
        //       they are rebuilt on every iteration, otherwise they pile up)
        //    3) [system] base prompt (OS, time) + facts
        //    4) the latest message
        let raw_messages: Vec<Message> = messages
            .lock()
            .await
            .messages
            .iter()
            .filter(|m| m.role != Role::System)
            .cloned()
            .collect();

        let static_prompt = cfg
            .llm
            .assist_prompt()
            .replace("{AGENTS_LIST}", &Manager::agents_doc().await);
        let top_system = join_blocks([
            static_prompt,
            user_prompt,
            global_notes_prompt,
            dialog_map_prompt,
        ]);
        let tail_system = join_blocks([base_system_prompt, notes_prompt, facts_prompt]);

        let mut builder = Messages::new()
            .message(Message::system(vec![top_system.into()]).visibility(Visibility::Internal));

        for m in raw_messages {
            builder = builder.message(m);
        }

        if !tail_system.trim().is_empty() {
            builder = builder.message(
                Message::system(vec![tail_system.into()]).visibility(Visibility::Internal),
            );
        }

        let messages = {
            let msgs = builder.message(message.clone());

            info!("Context prepared: {} messages", msgs.messages.len());
            // warn!("{msgs:#?}"); // DEBUG Messages debugging

            Arc::new(Mutex::new(msgs))
        };

        let mut agent_tasks: Vec<UseSkill> = vec![];
        // built-in tool calls in the order the model made them
        let mut calls: Vec<(String, Builtin)> = vec![];
        let mut final_text_response = str!();

        let mut retry_count = 0; // consecutive failures (the planning is retried in place)
        let mut total_errors = 0;
        let max_retries = exec_options.max_retries.max(1);
        let max_total_errors = exec_options.max_total_errors.max(max_retries);

        // LLM Planning cycle
        let planning_res: Result<()> = loop {
            agent_tasks.clear();
            calls.clear();
            let mut text_response = str!();

            if tx.is_closed() {
                return Err(Error::ConnectionClosed.into());
            }

            let mut completions = Completions::try_from(provider_options.clone())?;
            let mut tools_size = 0;
            if !last_round {
                let tools = Manager::basic_tools().await;
                tools_size = utils::tools_tokens(&tools);
                completions = completions.tools(tools);
            }

            usage.add_prompt(messages.lock().await.tokens_count as u64 + tools_size);

            let mut guard_msgs = messages.lock().await;
            let mut response = match completions.send(&mut guard_msgs).await {
                Ok(res) => res,
                Err(e) => {
                    retry_count += 1;
                    total_errors += 1;
                    match utils::heal(
                        &e.to_string(),
                        retry_count,
                        max_retries,
                        total_errors,
                        max_total_errors,
                        fallback_used,
                        &cfg,
                        &provider_options,
                    ) {
                        Heal::Retry => {
                            warn!(
                                "Failed to send query completions request ({retry_count}/{max_retries}): {e}"
                            );
                            messages.lock().await.add_message(
                                Message::user(vec![
                                    format!("An error occurred: {e}. Please try again to plan using the tools.").into(),
                                ])
                                .visibility(Visibility::Internal),
                            );
                            utils::backoff(retry_count).await;
                            continue;
                        }
                        Heal::Fallback(options) => {
                            warn!("Switching to the fallback model: {e}");
                            tx.send(
                                Event::Thinking("Switching to the fallback model...".into()).into(),
                            )
                            .await?;
                            fallback_used = true;
                            provider_options = options;
                            retry_count = 0;
                            continue;
                        }
                        Heal::GiveUp => {
                            break Err(Error::Custom(utils::give_up_message(&e.to_string())).into());
                        }
                    }
                }
            };

            let mut chunk_error = None::<DynError>;
            let mut tool_tokens = 0u64;
            while let Some(chunk) = tokio::select! {
                _ = tx.closed() => return Err(Error::ConnectionClosed.into()),
                chunk = response.next() => chunk,
            } {
                if let Ok(Chunk::Tool(tc)) = &chunk {
                    tool_tokens +=
                        utils::text_tokens(&format!("{}{}", tc.func.name, tc.func.json_str));
                }

                match chunk {
                    Ok(Chunk::Text(text_part)) => {
                        text_response.push_str(&text_part);
                        tx.send(Event::Answer(text_part).into()).await?;
                    }
                    Ok(Chunk::Tool(_)) if last_round => {
                        warn!("Tool call ignored: no tools on the last round");
                    }
                    Ok(Chunk::Tool(tool_call)) if tool_call.func.name == UseSkill::NAME => {
                        match tool_call.parse_args::<UseSkill>() {
                            Ok(mut task) => {
                                task.tool_call_id = tool_call.id;
                                agent_tasks.push(task);
                            }
                            Err(e) => {
                                chunk_error =
                                    Some(format!("Failed to parse {}: {e}", UseSkill::NAME).into());
                                break;
                            }
                        }
                    }
                    Ok(Chunk::Tool(tool_call)) => match Builtin::parse(&tool_call) {
                        Ok(builtin) => {
                            if let Builtin::Unknown(name) = &builtin {
                                warn!("Unknown tool call `{name}`");
                            }
                            calls.push((tool_call.id, builtin));
                        }
                        Err(e) => {
                            chunk_error = Some(e.into());
                            break;
                        }
                    },
                    Err(e) => {
                        chunk_error = Some(e.into());
                        break;
                    }
                }
            }
            drop(guard_msgs);

            usage.add_completion(utils::text_tokens(&text_response) + tool_tokens);

            if let Some(err) = chunk_error {
                retry_count += 1;
                total_errors += 1;
                match utils::heal(
                    &err.to_string(),
                    retry_count,
                    max_retries,
                    total_errors,
                    max_total_errors,
                    fallback_used,
                    &cfg,
                    &provider_options,
                ) {
                    Heal::Retry => {
                        warn!(
                            "Stream error on planning level ({retry_count}/{max_retries}): {err}"
                        );
                        messages.lock().await.add_message(
                            Message::user(vec![
                                format!("An error occurred during stream generation: {err}. Please try again.").into(),
                            ])
                            .visibility(Visibility::Internal),
                        );
                        utils::backoff(retry_count).await;
                        continue;
                    }
                    Heal::Fallback(options) => {
                        warn!("Switching to the fallback model: {err}");
                        tx.send(
                            Event::Thinking("Switching to the fallback model...".into()).into(),
                        )
                        .await?;
                        fallback_used = true;
                        provider_options = options;
                        retry_count = 0;
                        continue;
                    }
                    Heal::GiveUp => {
                        break Err(Error::Custom(utils::give_up_message(&err.to_string())).into());
                    }
                }
            }

            if agent_tasks.is_empty() && calls.is_empty() && text_response.trim().is_empty() {
                retry_count += 1;
                total_errors += 1;
                if retry_count < max_retries && total_errors <= max_total_errors {
                    let hint = if last_round {
                        "You returned an empty response. No tools are available now: write the final answer for the user in plain text."
                    } else {
                        "You returned an empty response. Execute tools or answer the user."
                    };
                    messages.lock().await.add_message(
                        Message::user(vec![hint.into()]).visibility(Visibility::Internal),
                    );
                    continue;
                } else {
                    break Err("Model failed to plan tasks: returned empty response".into());
                }
            }

            final_text_response = text_response;
            break Ok(());
        };

        // if planning has failed after all the retreats
        // (nothing has been executed yet, so repeating the iteration cannot duplicate side effects)
        if let Err(e) = planning_res {
            tx.send(Event::Error(e.to_string()).into()).await.ok();
            let prompt =
                format!("The planning failed with an error: {e}. Do you want to try again?");
            if ask_retry(&tx, prompt).await {
                info!(
                    "User requested retry after planning error. Retrying iteration {iteration}..."
                );
                continue 'iteration_loop;
            } else {
                return Err(e);
            }
        }

        // 3. Built-in tools, in the order the model called them (failures become results for the
        // model). A question to the user gates the actions of this step: something planned together
        // with a confirmation must not run before the answer is known.
        let has_asks = calls
            .iter()
            .any(|(_, call)| matches!(call, Builtin::AskUser(_)));
        let mut replies: Vec<tools::Reply> = vec![];
        {
            let ctx = tools::Ctx {
                sid,
                tx: &tx,
                session: Some(&session),
            };

            for (tool_call_id, call) in calls {
                let text = if has_asks && call.gated() {
                    NOT_RUN.to_owned()
                } else {
                    let reply = call.run(&ctx).await;
                    if tx.is_closed() {
                        return Err(Error::ConnectionClosed.into());
                    }
                    let text = reply.text.clone();
                    replies.push(reply);
                    text
                };

                messages
                    .lock()
                    .await
                    .push_content(Some(&tool_call_id), Content::text(text));
            }
        }

        if has_asks {
            let mut guard = messages.lock().await;
            for task in agent_tasks.drain(..) {
                guard.push_content(Some(&task.tool_call_id), Content::text(NOT_RUN.to_owned()));
            }
        }
        let has_tasks = !agent_tasks.is_empty();

        // 4. Parallel Tool/Agent Execution
        // A failed skill writes its error into the tool result itself (see `tools::handle_skill`),
        // so here only a disconnected client or a panic can fail the workers.
        let mut skill_outcomes: Vec<tools::SkillOutcome> = vec![];
        if has_tasks {
            info!("Executing {} agent tasks in parallel", agent_tasks.len());
            let mut workers = JoinSet::new();

            for task in agent_tasks {
                let session = session.clone();
                let messages = messages.clone();
                let current_path = current_path.clone();
                let tx = tx.clone();
                let usage = usage.clone();

                workers.spawn(
                    async move {
                        tools::handle_skill(
                            tx,
                            session.lock().await.info.clone(),
                            messages,
                            current_path,
                            task,
                            usage,
                        )
                        .await
                    }
                    .log_span(Span::current()),
                );
            }

            loop {
                tokio::select! {
                    _ = tx.closed() => {
                        warn!("Client disconnected, aborting agent execution");
                        workers.abort_all();
                        return Err(Error::ConnectionClosed.into());
                    }
                    maybe_res = workers.join_next() => {
                        match maybe_res {
                            Some(Ok(Ok(outcome))) => skill_outcomes.push(outcome),
                            Some(Ok(Err(e))) => {
                                error!("[handle_agent] Execution aborted: {e}");
                                workers.abort_all();
                                return Err(e);
                            }
                            Some(Err(e)) => {
                                error!("Agent task worker panicked: {e}");
                                workers.abort_all();
                                return Err(Error::Custom(e.to_string()).into());
                            }
                            None => break,
                        }
                    }
                }
            }
        }

        // 5. Recursion / Control Step Dispatch.
        // Silent tool results (a saved fact) do not need another LLM round
        // if the model has already answered the user.
        //
        // A single successful skill whose answer may be shown as is (`finalize` != "llm") needs no
        // follow-up round either: its text goes to the user directly (saves a full LLM call).
        // A script, a calculation and an answer of the user are never silent: the model has to
        // look at them (this is what a forgotten check used to cut off after `run_script`).
        let all_silent = replies.iter().all(|reply| reply.silent);
        let direct_answer = if skill_outcomes.len() == 1 && all_silent {
            skill_outcomes
                .pop()
                .filter(|o| o.direct && !o.failed && !o.text.trim().is_empty())
        } else {
            None
        };

        if let Some(outcome) = &direct_answer {
            let separator = if final_text_response.trim().is_empty() {
                ""
            } else {
                "\n\n"
            };
            let chunk = format!("{separator}{}", outcome.text.trim());
            tx.send(Event::Answer(chunk.clone()).into()).await?;
            final_text_response.push_str(&chunk);
        }

        let needs_followup = direct_answer.is_none()
            && (has_tasks
                || !all_silent
                || (!replies.is_empty() && final_text_response.trim().is_empty()));

        if needs_followup {
            if iteration + 1 >= max_iterations {
                warn!(
                    "Reached maximum allowed iterations ({}), stopping recursive execution.",
                    max_iterations
                );
                utils::send_usage(&tx, &usage).await;
                tx.send(Event::Finish.into()).await?;

                persist_turn_pair(
                    &session,
                    &messages,
                    root_user_msg.clone(),
                    &final_text_response,
                )
                .await?;
                Session::spawn_labeling(&session);
            } else {
                info!(
                    "Sub-tasks finished. Launching control query (iteration {})...",
                    iteration + 1
                );

                let mut control_text = cfg.llm.control_prompt().to_owned();
                if max_iterations > 1 && iteration + 2 >= max_iterations {
                    control_text.push_str(
                        "\n\nThis is the LAST step: no tools are available anymore. \
                         Report what was done and, honestly, what failed.",
                    );
                }
                let control_msg =
                    Message::user(vec![control_text.into()]).visibility(Visibility::Internal);

                handle_query(
                    sid,
                    tx,
                    session,
                    messages,
                    control_msg,
                    root_user_msg.clone(),
                    current_path,
                    iteration + 1,
                    facts_cache,
                    usage,
                )
                .await?;
            }
        } else {
            // no actions left (direct final response to the user)
            utils::send_usage(&tx, &usage).await;
            tx.send(Event::Finish.into()).await?;
            info!("Query processing finished completely.");

            persist_turn_pair(&session, &messages, root_user_msg, &final_text_response).await?;
            Session::spawn_labeling(&session);
        }

        break 'iteration_loop;
    }

    Ok(())
}

/// Joins non-empty prompt blocks.
fn join_blocks<const N: usize>(blocks: [String; N]) -> String {
    blocks
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n---\n")
}

/// Builds the block with the user's custom prompt (`/prompt`); empty text = no block.
fn build_user_prompt(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }

    format!("USER PROMPT (the user's own instructions, follow them):\n{text}")
}

/// Loads facts relevant to the user's message into a prompt block (empty if nothing is relevant).
///
/// The message is used as is (no translation: embeddings are multilingual); the block is limited
/// by the number of facts and by a character budget.
async fn load_facts_prompt(sid: SessionId, user_text: &str) -> String {
    if utils::is_trivial_message(user_text) {
        return String::new();
    }

    let user = match UserState::get_or_init(sid.user_id).await {
        Ok(user) => user,
        Err(e) => {
            error!("[Facts] Failed to get user state: {e}");
            return String::new();
        }
    };

    let ctx = &Config::get().context;
    let records = match user.search_facts(user_text, Some(ctx.limit())).await {
        Ok(records) => records,
        Err(e) => {
            error!("[Facts] Failed to search facts: {e}");
            return String::new();
        }
    };

    let budget = ctx.facts_max_chars;
    let mut out = String::new();
    let mut used = 0usize;
    for record in records {
        let line = format!("  * {}\n", record.data.text.trim());
        let len = line.chars().count();
        if used > 0 && used + len > budget {
            break;
        }
        used += len;
        out.push_str(&line);
    }

    if out.is_empty() {
        String::new()
    } else {
        format!("USER FACTS (relevant to this request, use when necessary):\n{out}")
    }
}

/// Persists `(User, Assistant)` pair when a top-level turn finishes.
async fn persist_turn_pair(
    session: &Arc<Mutex<Session>>,
    messages: &Arc<Mutex<Messages>>,
    root_user_msg: Option<Message>,
    final_text_response: &str,
) -> Result<()> {
    let Some(user_msg) = root_user_msg else {
        return Ok(());
    };

    let assistant_msg = if !final_text_response.trim().is_empty() {
        Message::assistant(vec![final_text_response.to_owned().into()], vec![])
    } else {
        messages
            .lock()
            .await
            .messages
            .iter()
            .rev()
            .find(|m| m.role.is_assistant())
            .cloned()
            .unwrap_or_else(|| Message::assistant(vec!["".into()], vec![]))
    };

    let pair = (user_msg, assistant_msg);
    session.lock().await.write_messages(pair).await?;

    Ok(())
}

/// Asks the user whether to try again after an error.
async fn ask_retry(tx: &Sender<Bytes>, prompt: String) -> bool {
    matches!(
        Dialog::confirm(tx, prompt, Some(Confirm::Yes), tools::DIALOG_TIMEOUT).await,
        Ok(Some(Confirm::Yes | Confirm::Always))
    )
}

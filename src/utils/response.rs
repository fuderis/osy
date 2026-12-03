use crate::prelude::*;

use crate::utils::{self, Elevation, Password, SudoAuth};

use osy_share::{CommandResult, Dialog, Event};
use rigging::{
    Stylize,
    render::SubWidgetPosition,
    style::{Align, LineStyle, SpinnerStyle},
    widgets::Confirm,
};

/// Attempts to type the sudo password.
const SUDO_ATTEMPTS: usize = 3;

/// Renders CLI response widget.
pub async fn render_response<T>(url: String, body: T) -> Result<()>
where
    T: Serialize + Send + 'static,
{
    let cfg = Config::get();
    let port = cfg.server.port;
    let base_url = format!("http://127.0.0.1:{port}");
    let brand_color = cfg.theme.brand_color();
    let alt_color = cfg.theme.alt_color();
    let blink_color = cfg.theme.blink_color();

    let timestamp = Local::now().format("%a %I:%M %p").to_string();

    super::text_widget("")
        .title(format!(" {timestamp} ").with(brand_color), Align::TopLeft)
        .spinner_style(SpinnerStyle::MiniDots)
        .spinner_color(brand_color)
        .prefix_line(LineStyle::Solid)
        .prefix_color(alt_color)
        .blink_color(blink_color)
        .handler(move |mut ctx| async move {
            let mut full_response = String::new();
            let mut status_msg: Option<String> = None;
            let mut usage_line: Option<String> = None;

            // establish async SSE event stream connection with server
            let res = Client::tcp()
                .post(&url)
                .json(&body)
                .stream::<Event>(1024)
                .await;

            match res {
                Ok(mut stream) => {
                    let mut received_any_event = false;

                    let update_ui = |state: &mut String, resp: &str, status: Option<&str>| match (
                        resp.is_empty(),
                        status,
                    ) {
                        (true, Some(st)) => *state = st.to_string(),
                        (false, Some(st)) => *state = format!("{resp}\n\n{st}"),
                        (_, None) => *state = resp.to_string(),
                    };

                    // process streaming tokens and update widget buffer in real time
                    while let Some(Ok(event)) = stream.recv().await {
                        received_any_event = true;

                        match event {
                            Event::Thinking(status) => {
                                status_msg = Some(format!("{}", status.italic().dim()));
                                update_ui(&mut ctx.state, &full_response, status_msg.as_deref());
                                ctx.sync();
                                ctx.notify();
                            }
                            Event::Answer(chunk) => {
                                status_msg = None;
                                full_response.push_str(&chunk);
                                update_ui(&mut ctx.state, &full_response, status_msg.as_deref());
                                ctx.sync();
                                ctx.notify();
                            }
                            Event::Error(err) => {
                                let formatted_err = if let Some((title, msg)) = err.split_once(':')
                                {
                                    format!(
                                        "{} {} {msg}",
                                        "Error:".red().bold(),
                                        title.trim().red().bold(),
                                    )
                                } else {
                                    format!("{} {}", "Error:".red().bold(), err.trim())
                                };

                                status_msg = Some(formatted_err);
                                update_ui(&mut ctx.state, &full_response, status_msg.as_deref());
                                ctx.sync();
                                ctx.notify();
                            }

                            // --- Interactive Dialog Event Handling ---
                            Event::Dialog(dialog_event) => match dialog_event {
                                // script execution on this machine (confirmation, sudo, capture)
                                Dialog::Script {
                                    id,
                                    code,
                                    needs_confirm,
                                } => {
                                    let use_sudo = super::uses_sudo(&code);

                                    // 1. the user sees the script and decides. `needs_confirm`
                                    // is `false` only for a sender that has already asked the
                                    // user itself (`Dialog::confirmed_script`, agents). Otherwise
                                    // the client classifies the script by itself (`utils::guard`):
                                    // read-only scripts run silently, everything else (and
                                    // anything dangerous) asks. The model's `run_script` always
                                    // sends `true`: it cannot skip the check.
                                    let assessment = utils::assess(&code);
                                    let mode = Config::get().execution.script_confirm;
                                    let mut approved = true;
                                    if needs_confirm && utils::needs_confirmation(mode, &assessment) {
                                        let confirm_block =
                                            super::confirm_widget(utils::confirm_prompt(
                                                &code,
                                                use_sudo,
                                                assessment.warning(),
                                            ));

                                        approved = matches!(
                                            ctx.show_sub_widget(
                                                confirm_block,
                                                SubWidgetPosition::Replace,
                                            )
                                            .await,
                                            Ok(Some(Confirm::Yes)) | Ok(Some(Confirm::Always))
                                        );
                                    }

                                    // 2. privileges: the WHOLE script runs as root, the password
                                    // goes to sudo's stdin and is never stored on disk
                                    let mut refusal: Option<String> = if approved {
                                        None
                                    } else {
                                        Some(
                                            "The user declined to run the script. Do not run it \
                                             again: ask the user what they want instead."
                                                .to_string(),
                                        )
                                    };
                                    let mut passwordless = false;
                                    let mut password: Option<Password> = None;

                                    if approved && use_sudo {
                                        match utils::sudo_probe().await {
                                            SudoAuth::Ready => passwordless = true,
                                            SudoAuth::Unavailable(why) => {
                                                refusal = Some(format!("sudo is not available: {why}"));
                                            }
                                            SudoAuth::NeedsPassword => {
                                                // a fresh password from the previous script
                                                if let Some(cached) = utils::cached_password() {
                                                    if utils::sudo_check_password(&cached).await {
                                                        password = Some(cached);
                                                    } else {
                                                        utils::forget_password();
                                                    }
                                                }

                                                let mut attempt = 0;
                                                while password.is_none() && attempt < SUDO_ATTEMPTS {
                                                    attempt += 1;
                                                    let title = if attempt == 1 {
                                                        " [sudo] password required "
                                                    } else {
                                                        " [sudo] wrong password, try again "
                                                    };
                                                    let input_block = super::input_widget()
                                                        .title(
                                                            title.bold().with(brand_color),
                                                            Align::TopLeft,
                                                        )
                                                        .margin_bottom(1)
                                                        .secret(true);

                                                    match ctx
                                                        .show_sub_widget(
                                                            input_block,
                                                            SubWidgetPosition::Replace,
                                                        )
                                                        .await
                                                    {
                                                        Ok(Some(typed)) if !typed.is_empty() => {
                                                            let typed = Password::new(
                                                                typed.trim_end_matches(['\r', '\n']),
                                                            );
                                                            if utils::sudo_check_password(&typed).await {
                                                                utils::remember_password(&typed);
                                                                password = Some(typed);
                                                            }
                                                        }
                                                        // cancelled or left empty
                                                        _ => {
                                                            refusal = Some(
                                                                "The sudo password was not provided."
                                                                    .to_string(),
                                                            );
                                                            break;
                                                        }
                                                    }
                                                }

                                                if password.is_none() && refusal.is_none() {
                                                    refusal = Some(format!(
                                                        "Incorrect sudo password ({SUDO_ATTEMPTS} attempts)."
                                                    ));
                                                }
                                            }
                                        }
                                    }

                                    // 3. run (or report the refusal)
                                    let result_payload: CommandResult = match refusal {
                                        Some(reason) => utils::failure(reason),
                                        None => {
                                            let heading = if use_sudo {
                                                "Executing script as root:"
                                            } else {
                                                "Executing script:"
                                            };
                                            let running_status = format!(
                                                "{}\n{}",
                                                heading.yellow().bold(),
                                                code.lines()
                                                    .map(|l| format!("  {l}"))
                                                    .collect::<Vec<_>>()
                                                    .join("\n")
                                                    .dim()
                                            );

                                            status_msg = Some(running_status);
                                            update_ui(
                                                &mut ctx.state,
                                                &full_response,
                                                status_msg.as_deref(),
                                            );
                                            ctx.sync();
                                            ctx.notify();

                                            let elevation = match (&password, passwordless) {
                                                (Some(pw), _) => Elevation::Password(pw),
                                                (None, true) => Elevation::Passwordless,
                                                (None, false) => Elevation::User,
                                            };
                                            utils::run_script(&code, elevation).await
                                        }
                                    };
                                    // the password is overwritten with zeros here
                                    drop(password);

                                    let callback_url = format!("{base_url}/callback/{id}");
                                    let _ = Client::tcp()
                                        .post(&callback_url)
                                        .json(&result_payload)
                                        .send()
                                        .await;

                                    status_msg = None;
                                    update_ui(
                                        &mut ctx.state,
                                        &full_response,
                                        status_msg.as_deref(),
                                    );
                                    ctx.sync();
                                    ctx.notify();
                                }

                                // action confirmation [y/n]
                                Dialog::Confirm {
                                    id,
                                    prompt,
                                    default,
                                } => {
                                    let mut confirm_block = super::confirm_widget(&prompt);
                                    if let Some(def) = default {
                                        confirm_block = confirm_block.default(def);
                                    }

                                    if let Ok(value) = ctx
                                        .show_sub_widget(confirm_block, SubWidgetPosition::Replace)
                                        .await
                                    {
                                        let callback_url = format!("{base_url}/callback/{id}");
                                        let _ = Client::tcp()
                                            .post(&callback_url)
                                            .json(&value)
                                            .send()
                                            .await;
                                    }
                                }

                                // text input (single line, multiline or secret)
                                Dialog::Input {
                                    id,
                                    prompt,
                                    placeholder,
                                    default,
                                    multiline,
                                    secret,
                                } => {
                                    let mut input_block = super::input_widget()
                                        .title(prompt.bold().with(brand_color), Align::TopLeft)
                                        .margin_bottom(1);

                                    if secret {
                                        // hidden input is a single line without a pre-filled value
                                        input_block = input_block.secret(true);
                                    } else {
                                        input_block = input_block.multiline(multiline);
                                        if let Some(def) = default {
                                            input_block = input_block.default_val(def);
                                        }
                                    }
                                    if let Some(ph) = placeholder {
                                        input_block = input_block.placeholder(ph.with(alt_color));
                                    }

                                    if let Ok(Some(res)) = ctx
                                        .show_sub_widget(input_block, SubWidgetPosition::Replace)
                                        .await
                                    {
                                        // a secret is sent as typed (spaces may belong to it)
                                        let empty = if secret {
                                            res.is_empty()
                                        } else {
                                            res.trim().is_empty()
                                        };
                                        let value = if empty { None } else { Some(res) };
                                        let callback_url = format!("{base_url}/callback/{id}");
                                        let _ = Client::tcp()
                                            .post(&callback_url)
                                            .json(&value)
                                            .send()
                                            .await;
                                    }
                                }

                                // select menu
                                Dialog::Select { id, prompt, items } => {
                                    let select_block = super::select_widget(prompt, items);

                                    if let Ok(value) = ctx
                                        .show_sub_widget(select_block, SubWidgetPosition::Replace)
                                        .await
                                    {
                                        let callback_url = format!("{base_url}/callback/{id}");
                                        let _ = Client::tcp()
                                            .post(&callback_url)
                                            .json(&value)
                                            .send()
                                            .await;
                                    }
                                }
                            },

                            Event::Usage {
                                prompt_tokens,
                                completion_tokens,
                                estimated,
                            } => {
                                let approx = if estimated { "~" } else { "" };
                                usage_line = Some(format!(
                                    "tokens {approx}{prompt_tokens} in / {approx}{completion_tokens} out"
                                ));
                            }

                            Event::Finish => {
                                if !full_response.trim().is_empty() {
                                    let _ = status_msg.take();
                                }

                                // the token footer is the last line of the finished answer
                                let footer = usage_line.take().map(|u| format!("{}", u.italic().dim()));
                                let status = status_msg.clone().or(footer);
                                update_ui(&mut ctx.state, &full_response, status.as_deref());
                                break;
                            }
                        }
                    }

                    if !received_any_event && full_response.is_empty() {
                        *ctx.state = format!(
                            "{} Server returned empty response (Check status/URL: {url})",
                            "Error:".red().bold()
                        );
                    }

                    ctx.sync();
                    ctx.notify();
                }
                Err(err) => {
                    *ctx.state = format!("\n{} Connection failed: {err}", "Error:".red().bold());
                    ctx.notify();
                }
            }
            ctx.finish();
        })
        .render()
        .await?;

    Ok(())
}

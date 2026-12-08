//! The fctl control plane: a Cloudflare Worker (Rust → wasm) with Durable
//! Objects. See docs/architecture.md.

mod access;
mod api;
mod auth;
mod autopilots;
mod claude_oversight;
mod config;
mod crypto;
mod ctx;
mod db;
mod delegations;
mod do_files;
mod do_fleet;
mod do_hooks;
mod do_notify;
mod do_schedule;
mod do_search;
mod do_session;
mod email;
mod error;
mod follow_ups;
mod github;
mod hooks;
mod housekeeping;
mod http;
mod id_tokens;
mod instance;
mod internal;
mod linear;
mod merge_checks;
mod model;
mod notify;
mod pools;
mod pull_requests;
mod push;
mod reviews;
mod schedules;
mod service_accounts;
mod sign_in;
mod slack;
mod slugs;
mod snapshots;
mod spec;
mod starts;
#[cfg(all(test, target_arch = "wasm32"))]
mod testing;
mod tickets;
mod triggers;
mod usage;
mod workspaces;

use ctx::Ctx;
pub use do_files::FilesObject;
pub use do_fleet::FleetObject;
pub use do_hooks::HooksObject;
pub use do_notify::NotifyObject;
pub use do_schedule::ScheduleObject;
pub use do_search::SearchObject;
pub use do_session::SessionObject;
use error::{AppError, AppResult};
use fctl_proto::ApiError;
pub use slack::socket::SlackObject;
use worker::{Context, Env, Method, Request, Response, ScheduleContext, ScheduledEvent, event};

#[event(fetch)]
pub async fn fetch(mut req: Request, env: Env, wctx: Context) -> worker::Result<Response> {
    if config::https_only(&env)
        && let Some((to, status)) =
            fctl_domain::https::redirect(req.url()?.as_str(), req.method().as_ref())
    {
        return Response::redirect_with_status(to.parse()?, status);
    }
    let path = req.path();
    if path == "/robots.txt" || path == "/sitemap.xml" {
        return crawlers(&env, &path);
    }
    // Each workspace's identity token issuer: its discovery document and
    // keys, for whoever checks its agents' tokens.
    if path.starts_with(fctl_domain::id_tokens::ISSUER_PATH) {
        return id_tokens::serve(&env, &req, &path).await;
    }
    // Runner pools' demand for Prometheus, with a token of its own
    // (`FCTL_METRICS_TOKEN`), which no other endpoint takes.
    if path == "/api/v1/metrics" && req.method() == Method::Get {
        return pools::metrics(&env, &req).await;
    }
    if !path.starts_with("/api/") {
        // Static assets are served before the Worker runs, unless the
        // instance takes only HTTPS (`run_worker_first` in its wrangler
        // config); otherwise what reaches us here is the SPA fallback.
        return match env.assets("ASSETS") {
            Ok(assets) => assets.fetch_request(req).await,
            Err(_) => Response::error("Not found", 404),
        };
    }
    let mut ctx = match Ctx::new(env, wctx, &req) {
        Ok(c) => c,
        Err(e) => return Ok(http::error_response(&e.0)),
    };
    let result = route(&mut ctx, &mut req, &path).await;
    let mut response = match result {
        Ok(r) => r,
        Err(e) => http::error_response(&e.0),
    };
    let headers = response.headers_mut();
    for c in &ctx.cookies {
        let _ = headers.append("Set-Cookie", c);
    }
    Ok(response)
}

/// `/robots.txt` and `/sitemap.xml` (`fctl_domain::crawlers`): an instance
/// whose deployment opens it to search engines lets them index its public
/// pages; any other has no sitemap.
fn crawlers(env: &Env, path: &str) -> worker::Result<Response> {
    let cfg = config::Config::from_env(env);
    let (body, content_type) = if path == "/robots.txt" {
        (
            fctl_domain::crawlers::robots_txt(
                &cfg.public_url,
                cfg.search_engines,
                cfg.early_access,
            ),
            "text/plain; charset=utf-8",
        )
    } else if cfg.search_engines {
        (
            fctl_domain::crawlers::sitemap_xml(&cfg.public_url, cfg.early_access),
            "application/xml; charset=utf-8",
        )
    } else {
        return Response::error("Not found", 404);
    };
    let mut response = Response::ok(body)?;
    let headers = response.headers_mut();
    headers.set("Content-Type", content_type)?;
    headers.set("Cache-Control", "public, max-age=3600")?;
    headers.set("X-Content-Type-Options", "nosniff")?;
    Ok(response)
}

/// The hourly cron trigger (see `housekeeping`).
#[event(scheduled)]
pub async fn scheduled(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    if let Err(e) = housekeeping::run(&env, ctx::now_ms()).await {
        worker::console_error!("housekeeping failed: {}", e.0.message);
    }
}

async fn route(ctx: &mut Ctx, req: &mut Request, path: &str) -> AppResult<Response> {
    let method = req.method();
    let segs: Vec<&str> = path.trim_end_matches('/').split('/').skip(3).collect();
    if !path.starts_with("/api/v1/") {
        return Err(AppError(ApiError::not_found("Endpoint")));
    }
    // Authenticate everything; anonymous endpoints simply ignore the result.
    auth::authenticate(ctx, req).await?;
    if !http::is_safe_method(&method) && ctx.auth.as_ref().is_some_and(|a| a.via_cookie) {
        http::check_same_origin(req, ctx.cfg.origin(), ctx.cfg.dev)?;
    }
    // Accounts the instance requires two-factor of, without it, only set it up.
    if ctx
        .auth
        .as_ref()
        .is_some_and(|a| a.two_factor_setup_required)
        && !api::two_factor::open_while_required(&method, segs.as_slice())
    {
        return Err(api::two_factor::setup_required_error(ctx));
    }
    // A service account acts for the person a request names, or reads its
    // workspace (`crate::service_accounts`); limited access tokens reach
    // projects and sessions only (`fctl_domain::limits`), and their roles
    // there are capped as well.
    if ctx.service_account().is_some() {
        service_accounts::gate(ctx, req, method.as_ref(), segs.as_slice()).await?;
    } else if crate::http::header(req, fctl_proto::service_accounts::ON_BEHALF_OF).is_some() {
        return Err(AppError(ApiError::bad_request(
            "Only a service account acts for someone else (Fctl-On-Behalf-Of): send its token as the bearer token.",
        )));
    } else if let Some(limits) = ctx.limits() {
        fctl_domain::limits::allows(limits.access, method.as_ref(), segs.as_slice())
            .map_err(AppError)?;
    }
    // Admin tokens reach the admin API's people endpoints alone, and what
    // reaches past what admins do signed in takes one
    // (`fctl_domain::admin_tokens`).
    if ctx.admin_token().is_some() {
        fctl_domain::admin_tokens::allows(method.as_ref(), segs.as_slice()).map_err(AppError)?;
    } else if fctl_domain::admin_tokens::only_tokens(method.as_ref(), segs.as_slice()) {
        return Err(AppError(match ctx.auth {
            Some(_) => fctl_domain::admin_tokens::needs_token(ctx.cfg.admin_tokens),
            None => ApiError::unauthorized(),
        }));
    }
    // What agents ask of the control plane through their host, ahead of the
    // routes: an autopilot's requests to the API come this way, and go
    // through `dispatch` themselves (`route_autopilot`), which so runs once
    // at a time on the stack, as its frames are large.
    match (&method, segs.as_slice()) {
        (Method::Post, ["runner", "sessions", id, "calls"]) => {
            return api::calls::runner_call(ctx, req, id).await;
        }
        (Method::Post, ["runner", "sessions", id, "relay"]) => {
            return api::calls::runner_relay(ctx, req, id).await;
        }
        _ => {}
    }
    dispatch(ctx, req, method, segs.as_slice()).await
}

/// An autopilot's request, from its own session's sandbox
/// (`crate::autopilots::relay`), for `ctx`, whose caller is the autopilot
/// acting as its owner: what `fctl_domain::autopilot::allows` lets it do,
/// in place of the checks of `route`, then the same handlers.
pub(crate) async fn route_autopilot(
    ctx: &mut Ctx,
    req: &mut Request,
    path: &str,
    body: Option<&serde_json::Value>,
) -> AppResult<Response> {
    let method = req.method();
    if !path.starts_with("/api/v1/") {
        return Err(AppError(ApiError::not_found("Endpoint")));
    }
    let segs: Vec<&str> = path.trim_end_matches('/').split('/').skip(3).collect();
    crate::autopilots::gate(ctx, method.as_ref(), segs.as_slice(), body).await?;
    dispatch(ctx, req, method, segs.as_slice()).await
}

/// The route a request takes. Unoptimized (`cargo xtask dev`'s Worker, the
/// wasm tests), a function's stack frame keeps a slot for the future of
/// each of its routes, which together came near the Worker's 1 MiB stack:
/// the routes come in two halves, tried one after the other, so that only
/// one half's frame is ever on the stack. Add a route to the smaller one.
async fn dispatch(
    ctx: &mut Ctx,
    req: &mut Request,
    method: Method,
    segs: &[&str],
) -> AppResult<Response> {
    if let Some(answer) = Box::pin(dispatch_first(ctx, req, method.clone(), segs)).await {
        return answer;
    }
    Box::pin(dispatch_rest(ctx, req, method, segs)).await
}

/// [`dispatch`]'s first half: the instance, signing in, accounts, admins,
/// workspaces, integrations, runners and projects.
async fn dispatch_first(
    ctx: &mut Ctx,
    req: &mut Request,
    method: Method,
    segs: &[&str],
) -> Option<AppResult<Response>> {
    use Method::*;
    Some(match (method, segs) {
        // Slack's routes come as one, for the same reason as the halves.
        (method, segs) if api::slack::routes(segs) => {
            Box::pin(api::slack::route(ctx, req, method, segs)).await
        }
        (Get, ["instance"]) => api::auth::instance(ctx).await,
        (Post, ["setup"]) => api::auth::setup(ctx, req).await,
        (Get, ["invites", token]) => api::auth::invite_preview(ctx, token).await,
        (Post, ["access-requests"]) => api::early_access::request(ctx, req).await,
        (Post, ["access-requests", "withdraw"]) => api::early_access::withdraw(ctx, req).await,
        (Post, ["invites", token, "connect"]) => api::emails::connect_invite(ctx, token).await,
        (Post, ["auth", "signup"]) => api::auth::signup(ctx, req).await,
        (Post, ["auth", "login"]) => api::auth::login(ctx, req).await,
        (Post, ["auth", "logout"]) => api::auth::logout(ctx).await,
        (Get, ["auth", "me"]) => api::auth::get_me(ctx).await,
        (Patch, ["auth", "me"]) => api::auth::update_me(ctx, req).await,
        (Post, ["auth", "password"]) => api::auth::change_password(ctx, req).await,
        (Post, ["auth", "password", "forgot"]) => api::auth::forgot_password(ctx, req).await,
        (Post, ["auth", "password", "reset"]) => api::auth::reset_password(ctx, req).await,
        (Get, ["auth", "two-factor", "challenge"]) => api::two_factor::current(ctx, req).await,
        (Post, ["auth", "two-factor", "verify"]) => api::two_factor::verify(ctx, req).await,
        (Post, ["auth", "two-factor", "cancel"]) => api::two_factor::cancel(ctx, req).await,
        (Post, ["auth", "two-factor", "passkey"]) => {
            api::passkeys::second_factor_options(ctx, req).await
        }
        (Get, ["auth", "verify"]) => api::verify::status(ctx).await,
        (Post, ["auth", "verify"]) => api::verify::verify(ctx, req).await,
        (Post, ["auth", "verify", "passkey"]) => api::passkeys::verify_options(ctx).await,
        (Post, ["auth", "verify", "device"]) => api::verify::device(ctx, req).await,
        (Post, ["auth", "passkey", "options"]) => api::passkeys::sign_in_options(ctx).await,
        (Post, ["auth", "passkey"]) => api::passkeys::sign_in(ctx, req).await,
        (Get, ["auth", "google", "start"]) => api::google::start(ctx, req).await,
        (Get, ["auth", "google", "callback"]) => api::google::callback(ctx, req).await,
        (Delete, ["auth", "identities", id]) => api::sign_in::unlink(ctx, id).await,
        (Get, ["auth", "tokens"]) => api::tokens::list(ctx).await,
        (Post, ["auth", "tokens"]) => api::tokens::create(ctx, req).await,
        (Delete, ["auth", "tokens", id]) => api::tokens::delete(ctx, id).await,
        (Post, ["auth", "device"]) => api::auth::device_start(ctx, req).await,
        (Post, ["auth", "device", "token"]) => api::auth::device_poll(ctx, req).await,
        (Get, ["auth", "device", code]) => api::auth::device_info(ctx, code).await,
        (Post, ["auth", "device", code]) => api::auth::device_decide(ctx, req, code).await,
        (Get, ["health"]) => {
            http::ok(&serde_json::json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }))
        }

        // Admin
        (Get, ["admin", "users"]) => api::admin::users(ctx).await,
        (Get, ["admin", "claude"]) => api::admin::claude(ctx).await,
        (Patch, ["admin", "users", id]) => {
            api::admin::update_user(ctx, req, &http::decode(id)).await
        }
        (Delete, ["admin", "users", id]) => api::admin::delete_user(ctx, &http::decode(id)).await,
        (Post, ["admin", "users", id, "reset-link"]) => {
            api::admin::reset_link(ctx, &http::decode(id)).await
        }
        (Delete, ["admin", "users", id, "identities", provider]) => {
            api::admin::unlink(ctx, &http::decode(id), &http::decode(provider)).await
        }
        // What admin tokens do (`fctl_domain::admin_tokens`).
        (Post, ["admin", "users"]) => api::provision::create(ctx, req).await,
        (Get, ["admin", "users", id]) => api::provision::get(ctx, &http::decode(id)).await,
        (Put, ["admin", "users", id, "avatar"]) => {
            api::provision::set_avatar(ctx, req, &http::decode(id)).await
        }
        (Delete, ["admin", "users", id, "avatar"]) => {
            api::provision::remove_avatar(ctx, &http::decode(id)).await
        }
        (Put, ["admin", "users", id, "claude"]) => {
            api::provision::set_claude(ctx, req, &http::decode(id)).await
        }
        (Delete, ["admin", "users", id, "claude"]) => {
            api::provision::remove_claude(ctx, &http::decode(id)).await
        }
        (Put, ["admin", "users", id, "workspaces", workspace]) => {
            api::provision::set_workspace(ctx, req, &http::decode(id), &http::decode(workspace))
                .await
        }
        (Delete, ["admin", "users", id, "workspaces", workspace]) => {
            api::provision::leave_workspace(ctx, &http::decode(id), &http::decode(workspace)).await
        }
        (Put, ["admin", "users", id, "projects", project]) => {
            api::provision::set_project(ctx, req, &http::decode(id), &http::decode(project)).await
        }
        (Delete, ["admin", "users", id, "projects", project]) => {
            api::provision::leave_project(ctx, &http::decode(id), &http::decode(project)).await
        }
        (Get, ["admin", "tokens"]) => api::admin_tokens::list(ctx).await,
        (Post, ["admin", "tokens"]) => api::admin_tokens::create(ctx, req).await,
        (Delete, ["admin", "tokens", id]) => api::admin_tokens::revoke(ctx, id).await,
        (Delete, ["admin", "users", id, "two-factor"]) => {
            api::two_factor::admin_reset(ctx, id).await
        }
        (Get, ["admin", "allowlist"]) => api::admin::allowlist(ctx).await,
        (Post, ["admin", "allowlist"]) => api::admin::add_allow(ctx, req).await,
        (Delete, ["admin", "allowlist", id]) => api::admin::remove_allow(ctx, id).await,
        (Get, ["admin", "reserved-slugs"]) => api::admin::reserved_slugs(ctx).await,
        (Post, ["admin", "reserved-slugs"]) => api::admin::reserve_slug(ctx, req).await,
        (Delete, ["admin", "reserved-slugs", slug]) => {
            api::admin::unreserve_slug(ctx, &http::decode(slug)).await
        }
        (Post, ["admin", "invites"]) => api::admin::create_invite(ctx, req).await,
        (Delete, ["admin", "invites", id]) => api::admin::revoke_invite(ctx, id).await,
        (Get, ["admin", "access-requests"]) => api::early_access::list(ctx).await,
        (Delete, ["admin", "access-requests", id]) => api::early_access::remove(ctx, id).await,
        (Get, ["admin", "audit"]) => api::admin::audit(ctx, req).await,
        (Get, ["admin", "settings"]) => api::admin::settings(ctx).await,
        (Get, ["admin", "sign-in"]) => api::sign_in::overview(ctx).await,
        (Post, ["admin", "sign-in", "preview"]) => api::sign_in::preview(ctx, req).await,
        (Post, ["admin", "sign-in", "sessions", "preview"]) => {
            api::sign_in::sessions_preview(ctx, req).await
        }
        (Patch, ["admin", "settings"]) => api::admin::update_settings(ctx, req).await,
        (Post, ["admin", "transfer"]) => api::admin::transfer(ctx, req).await,
        (Get, ["admin", "workspaces"]) => api::admin::workspaces(ctx).await,
        (Post, ["admin", "workspaces", id, "delete"]) => {
            api::admin::delete_workspace(ctx, req, id).await
        }
        (Post, ["admin", "workspaces", id, "primary"]) => {
            api::admin::workspace_primary(ctx, req, id).await
        }
        (Get, ["admin", "github"]) => api::github::admin_list(ctx).await,
        (Delete, ["admin", "github", account, "workspaces", workspace]) => {
            api::github::admin_disconnect(ctx, &http::decode(account), workspace).await
        }

        // Workspaces
        (Get, ["workspaces"]) => api::workspaces::list(ctx).await,
        (Post, ["workspaces"]) => api::workspaces::create(ctx, req).await,
        (Get, ["workspaces", id]) => api::workspaces::get(ctx, id).await,
        (Patch, ["workspaces", id]) => api::workspaces::update(ctx, req, id).await,
        (Post, ["workspaces", id, "delete"]) => api::workspaces::delete(ctx, req, id).await,
        (Get, ["workspaces", id, "avatar"]) => api::workspaces::avatar(ctx, id).await,
        (Put, ["workspaces", id, "avatar"]) => api::workspaces::set_avatar(ctx, req, id).await,
        (Delete, ["workspaces", id, "avatar"]) => api::workspaces::remove_avatar(ctx, id).await,
        (Get, ["workspaces", id, "members"]) => api::workspaces::members(ctx, id).await,
        (Get, ["workspaces", id, "claude"]) => api::workspaces::claude(ctx, id).await,
        (Patch, ["workspaces", id, "members", user]) => {
            api::workspaces::set_member_role(ctx, req, id, user).await
        }
        (Delete, ["workspaces", id, "members", user]) => {
            api::workspaces::remove_member(ctx, id, user).await
        }
        (Post, ["workspaces", id, "invitations"]) => {
            api::workspaces::create_invitation(ctx, req, id).await
        }
        (Delete, ["workspaces", id, "invitations", invitation]) => {
            api::workspaces::revoke_invitation(ctx, id, invitation).await
        }
        (Post, ["workspaces", id, "transfer"]) => api::workspaces::transfer(ctx, req, id).await,
        (Patch, ["workspaces", id, "membership"]) => {
            api::workspaces::update_membership(ctx, req, id).await
        }
        (Get, ["workspaces", id, "audit"]) => api::workspaces::audit(ctx, req, id).await,
        (Get, ["workspaces", id, "runners"]) => api::workspaces::runners(ctx, id).await,
        (Get, ["workspaces", id, "snapshots"]) => api::workspaces::snapshots(ctx, id).await,
        (Post, ["workspaces", id, "runners"]) => api::workspaces::create_runner(ctx, req, id).await,
        (Get, ["workspaces", id, "service-accounts"]) => api::service_accounts::list(ctx, id).await,
        (Post, ["workspaces", id, "service-accounts"]) => {
            api::service_accounts::create(ctx, req, id).await
        }
        (Get, ["workspaces", id, "enrollment-tokens"]) => api::enrollment::list(ctx, id).await,
        (Post, ["workspaces", id, "enrollment-tokens"]) => {
            api::enrollment::create(ctx, req, id).await
        }
        (Delete, ["workspaces", id, "enrollment-tokens", token]) => {
            api::enrollment::revoke(ctx, id, token).await
        }
        (Patch, ["workspaces", id, "enrollment-tokens", token]) => {
            api::enrollment::update(ctx, req, id, token).await
        }
        (Get, ["workspaces", id, "runners", "demand"]) => {
            api::enrollment::workspace_demand(ctx, req, id).await
        }
        (Put, ["workspaces", id, "runners", runner]) => {
            api::workspaces::add_runner(ctx, req, id, runner).await
        }
        (Delete, ["workspaces", id, "runners", runner]) => {
            api::workspaces::remove_runner(ctx, id, runner).await
        }
        (Get, ["workspaces", id, "github"]) => api::github::workspace(ctx, id).await,
        (Get, ["workspaces", id, "github", "review-app"]) => {
            api::review_app::workspace(ctx, id).await
        }
        (Post, ["workspaces", id, "github"]) => {
            api::github::connect_from_older_cli(ctx, req, id).await
        }
        (Post, ["workspaces", id, "github", "connect"]) => api::github::connect(ctx, req, id).await,
        (Delete, ["workspaces", id, "github", account]) => {
            api::github::disconnect(ctx, id, &http::decode(account)).await
        }
        (Post, ["workspaces", id, "github", "offers", account]) => {
            api::github::choose(ctx, req, id, &http::decode(account)).await
        }
        (Delete, ["workspaces", id, "github", "offers", account]) => {
            api::github::dismiss(ctx, id, &http::decode(account)).await
        }
        (Get, ["workspaces", id, "linear"]) => api::linear::workspace(ctx, id).await,
        (Post, ["workspaces", id, "linear", "connect"]) => api::linear::connect(ctx, req, id).await,
        (Delete, ["workspaces", id, "linear", organization]) => {
            api::linear::disconnect(ctx, id, organization).await
        }
        (Get, ["workspaces", id, "linear", organization, "teams"]) => {
            api::linear::teams(ctx, id, organization).await
        }
        // Service accounts
        (Get, ["service-account"]) => api::service_accounts::whoami(ctx).await,
        (Get, ["service-accounts", id]) => api::service_accounts::get(ctx, id).await,
        (Patch, ["service-accounts", id]) => api::service_accounts::update(ctx, req, id).await,
        (Delete, ["service-accounts", id]) => api::service_accounts::delete(ctx, id).await,
        (Post, ["service-accounts", id, "secret"]) => {
            api::service_accounts::new_secret_for(ctx, id).await
        }
        (Put, ["service-accounts", id, "answer"]) => {
            api::service_accounts::answer(ctx, req, id).await
        }
        (Get, ["service-accounts", id, "people"]) => api::service_accounts::people(ctx, id).await,
        (Post, ["invitations", id, "accept"]) => api::workspaces::accept(ctx, id).await,
        (Post, ["invitations", id, "decline"]) => api::workspaces::decline(ctx, id).await,
        (Get, ["github", "install"]) => api::github::install(ctx, req).await,
        (Get, ["github", "installed"]) => api::github::installed(ctx, req).await,
        (Get, ["github", "connect"]) => api::github::connect_link(ctx, req).await,
        (Get, ["github", "authorized"]) => api::github::authorized(ctx, req).await,
        (Get, ["github-review", "install"]) => api::review_app::install(ctx, req).await,
        (Get, ["github-review", "installed"]) => api::review_app::installed(ctx, req).await,
        // GitHub's webhook: signed with its secret, not by a person.
        (Post, ["github", "webhook"]) => api::webhooks::receive(ctx, req).await,
        (Get, ["linear", "connect"]) => api::linear::connect_link(ctx, req).await,
        (Get, ["linear", "link"]) => api::linear::link(ctx, req).await,
        (Get, ["linear", "installed"]) => api::linear::installed(ctx, req).await,
        // Linear's webhook: signed with its secret, not by a person.
        (Post, ["linear", "webhook"]) => api::linear::webhook(ctx, req).await,

        // Runners (admin) and hosts
        (Get, ["runners"]) => api::runners::list(ctx).await,
        (Post, ["runners"]) => api::runners::create(ctx, req).await,
        (Patch, ["runners", id]) => api::runners::update(ctx, req, id).await,
        (Delete, ["runners", id]) => api::runners::delete(ctx, id).await,
        (Post, ["runners", id, "token"]) => api::runners::rotate_token(ctx, id).await,
        (Post, ["runners", id, "approve"]) => api::runners::approve(ctx, id).await,
        (Post, ["runners", id, "reject"]) => api::runners::reject(ctx, id).await,
        (Get, ["runner"]) => api::runners::this_runner(ctx, req).await,
        (Delete, ["runner"]) => api::runners::remove_this_runner(ctx, req).await,
        (Get, ["runner", "enroll"]) => api::enrollment::info(ctx, req).await,
        (Get, ["runner", "enroll", "demand"]) => api::enrollment::demand(ctx, req).await,
        (Post, ["runner", "enroll"]) => api::enrollment::enroll(ctx, req).await,
        (Post, ["runner", "drain"]) => api::runners::drain_this_runner(ctx, req).await,
        (Get, ["runner", "connect"]) => api::runners::connect(ctx, req).await,
        (Get, ["runner", "sessions", id, "uplink"]) => api::runners::uplink(ctx, req, id).await,
        (Get, ["runner", "sessions", id, "attachments", file]) => {
            api::attachments::runner_download(ctx, req, id, file).await
        }
        (Post, ["runner", "sessions", id, "published"]) => {
            api::published::runner_publish(ctx, req, id).await
        }
        (Put, ["runner", "sessions", id, "snapshots", snapshot, "parts", n]) => {
            api::snapshots::put_part(ctx, req, id, snapshot, n).await
        }
        (Get, ["runner", "sessions", id, "snapshots", snapshot, "parts", n]) => {
            api::snapshots::get_part(ctx, req, id, snapshot, n).await
        }
        (Post, ["runner", "sessions", id, "snapshots", snapshot]) => {
            api::snapshots::commit(ctx, req, id, snapshot).await
        }
        (Get, ["feed", "ws"]) => api::runners::feed(ctx, req).await,

        // Projects
        (Get, ["projects"]) => api::projects::list(ctx, req).await,
        (Post, ["projects"]) => api::projects::create(ctx, req).await,
        (Get, ["projects", id]) => api::projects::get(ctx, id).await,
        (Patch, ["projects", id]) => api::projects::update(ctx, req, id).await,
        (Delete, ["projects", id]) => api::projects::delete(ctx, id).await,
        (Get, ["projects", id, "members"]) => api::projects::members(ctx, id).await,
        (Post, ["projects", id, "members"]) => api::projects::add_member(ctx, req, id).await,
        (Patch, ["projects", id, "members", user]) => {
            api::projects::set_member_role(ctx, req, id, user).await
        }
        (Delete, ["projects", id, "members", user]) => {
            api::projects::remove_member(ctx, id, user).await
        }
        (Get, ["projects", id, "identity"]) => api::projects::identity(ctx, id).await,
        (Get, ["projects", id, "secrets"]) => api::projects::secrets(ctx, id).await,
        (Put, ["projects", id, "secrets", name]) => {
            api::projects::set_secret(ctx, req, id, name).await
        }
        (Delete, ["projects", id, "secrets", name]) => {
            api::projects::delete_secret(ctx, id, name).await
        }
        (Get, ["projects", id, "repos"]) => api::repos::list(ctx, id).await,
        (Post, ["projects", id, "repos"]) => api::repos::add(ctx, req, id).await,
        (Delete, ["projects", id, "repos", owner, name]) => {
            api::repos::remove(ctx, id, owner, name).await
        }
        (Post, ["projects", id, "sessions"]) => api::sessions::create(ctx, req, id).await,
        _ => return None,
    })
}

/// [`dispatch`]'s second half: autopilots, webhooks, sessions and the
/// rest.
async fn dispatch_rest(
    ctx: &mut Ctx,
    req: &mut Request,
    method: Method,
    segs: &[&str],
) -> AppResult<Response> {
    use Method::*;
    match (method, segs) {
        // A runner's AWS Lambda microVMs, as one sub-router.
        (method, segs) if api::microvms::routes(segs) => {
            Box::pin(api::microvms::route(ctx, req, method, segs)).await
        }
        // Autopilots (experimental)
        (Get, ["autopilots", "asks"]) => api::autopilots::open_asks(ctx).await,
        (Get, ["projects", id, "autopilot"]) => api::autopilots::get(ctx, id).await,
        (Put, ["projects", id, "autopilot"]) => api::autopilots::put(ctx, req, id).await,
        (Post, ["projects", id, "autopilot", "off"]) => api::autopilots::off(ctx, req, id).await,
        (Post, ["projects", id, "autopilot", "pause"]) => {
            api::autopilots::pause(ctx, req, id).await
        }
        (Post, ["projects", id, "autopilot", "resume"]) => api::autopilots::resume(ctx, id).await,
        (Post, ["projects", id, "autopilot", "wake"]) => api::autopilots::wake(ctx, req, id).await,
        (Get, ["projects", id, "autopilot", "brief"]) => api::autopilots::brief(ctx, req, id).await,
        (Get, ["projects", id, "autopilot", "log"]) => api::autopilots::log(ctx, req, id).await,
        (Post, ["projects", id, "autopilot", "log"]) => {
            api::autopilots::write_log(ctx, req, id).await
        }
        (Put, ["projects", id, "autopilot", "plan"]) => api::autopilots::plan(ctx, req, id).await,
        (Get, ["projects", id, "autopilot", "files"]) => api::autopilots::files(ctx, id).await,
        (Get, ["projects", id, "autopilot", "files", name]) => {
            api::autopilots::file(ctx, id, name).await
        }
        (Put, ["projects", id, "autopilot", "files", name]) => {
            api::autopilots::put_file(ctx, req, id, name).await
        }
        (Delete, ["projects", id, "autopilot", "files", name]) => {
            api::autopilots::remove_file(ctx, id, name).await
        }
        (Post, ["projects", id, "autopilot", "notes"]) => {
            api::autopilots::add_note(ctx, req, id).await
        }
        (Delete, ["projects", id, "autopilot", "notes", note]) => {
            api::autopilots::remove_note(ctx, id, note).await
        }
        (Post, ["projects", id, "autopilot", "asks"]) => api::autopilots::ask(ctx, req, id).await,
        (Delete, ["projects", id, "autopilot", "asks", ask]) => {
            api::autopilots::withdraw(ctx, id, ask).await
        }
        (Delete, ["projects", id, "autopilot", "held", held]) => {
            api::autopilots::take_back(ctx, id, held).await
        }
        (Post, ["projects", id, "autopilot", "asks", ask, "answer"]) => {
            api::autopilots::answer(ctx, req, id, ask).await
        }
        (Post, ["projects", id, "autopilot", "asks", ask, "decline"]) => {
            api::autopilots::decline(ctx, req, id, ask).await
        }
        (Get, ["projects", id, "memories"]) => api::memories::project_list(ctx, req, id).await,
        (Post, ["projects", id, "memories"]) => api::memories::add(ctx, req, id).await,
        (Get, ["memories", id]) => api::memories::get(ctx, id).await,
        (Patch, ["memories", id]) => api::memories::update(ctx, req, id).await,
        (Delete, ["memories", id]) => api::memories::delete(ctx, id).await,
        (Delete, ["projects", id, "memories", "stale"]) => {
            api::memories::delete_stale(ctx, id).await
        }
        (Get, ["projects", id, "review-agents"]) => api::reviews::get_settings(ctx, id).await,
        (Patch, ["projects", id, "review-agents"]) => {
            api::reviews::update_settings(ctx, req, id).await
        }
        (Get, ["projects", id, "review-agents", "bots"]) => api::reviews::bots(ctx, id).await,
        (Get, ["projects", id, "review-agents", "bots", name]) => {
            api::reviews::bot(ctx, id, &http::decode(name)).await
        }
        (Get, ["projects", id, "reviews"]) => api::reviews::list(ctx, req, id).await,
        (Post, ["projects", id, "reviews"]) => api::reviews::start(ctx, req, id).await,
        (Get, ["projects", id, "retrospectives"]) => {
            api::retrospectives::project_list(ctx, req, id).await
        }
        (Delete, ["retrospectives", id]) => api::retrospectives::delete(ctx, id).await,
        (Get, ["projects", id, "tickets"]) => api::tickets::get(ctx, id).await,
        (Get, ["projects", id, "schedules"]) => api::schedules::list(ctx, id).await,
        (Post, ["projects", id, "schedules"]) => api::schedules::create(ctx, req, id).await,
        (Get, ["schedules", id]) => api::schedules::get(ctx, id).await,
        (Patch, ["schedules", id]) => api::schedules::update(ctx, req, id).await,
        (Delete, ["schedules", id]) => api::schedules::delete(ctx, id).await,
        (Get, ["schedules", id, "runs"]) => api::schedules::runs(ctx, req, id).await,
        (Post, ["schedules", id, "runs"]) => api::schedules::run(ctx, req, id).await,
        // Webhooks
        (Get, ["webhook-events"]) => api::hooks::events(ctx).await,
        (Get, ["workspaces", id, "webhooks"]) => api::hooks::workspace_list(ctx, id).await,
        (Post, ["workspaces", id, "webhooks"]) => api::hooks::workspace_create(ctx, req, id).await,
        (Get, ["projects", id, "webhooks"]) => api::hooks::project_list(ctx, id).await,
        (Post, ["projects", id, "webhooks"]) => api::hooks::project_create(ctx, req, id).await,
        (Get, ["webhooks", id]) => api::hooks::get(ctx, id).await,
        (Patch, ["webhooks", id]) => api::hooks::update(ctx, req, id).await,
        (Delete, ["webhooks", id]) => api::hooks::delete(ctx, id).await,
        (Get, ["webhooks", id, "secret"]) => api::hooks::secret(ctx, id).await,
        (Post, ["webhooks", id, "secret"]) => api::hooks::rotate(ctx, id).await,
        (Post, ["webhooks", id, "test"]) => api::hooks::test(ctx, req, id).await,
        (Get, ["webhooks", id, "deliveries"]) => api::hooks::deliveries(ctx, req, id).await,
        (Post, ["webhooks", id, "deliveries", "resend-failed"]) => {
            api::hooks::resend_failed(ctx, req, id).await
        }
        (Get, ["webhooks", id, "deliveries", delivery]) => {
            api::hooks::delivery(ctx, id, delivery).await
        }
        (Post, ["webhooks", id, "deliveries", delivery, "resend"]) => {
            api::hooks::resend(ctx, id, delivery).await
        }
        (Post, ["projects", id, "attachments"]) => api::attachments::upload(ctx, req, id).await,
        (Get, ["github"]) => api::projects::github_info(ctx).await,
        (Get, ["github", "repos"]) => api::projects::github_repos(ctx, req).await,

        // Sessions
        (Get, ["sessions"]) => api::sessions::list(ctx, req).await,
        (Get, ["search"]) => api::search::search(ctx, req).await,
        (Get, ["sessions", id]) => api::sessions::get(ctx, id).await,
        (Patch, ["sessions", id]) => api::sessions::update(ctx, req, id).await,
        (Post, ["sessions", id, "messages"]) => api::sessions::send_message(ctx, req, id).await,
        (Post, ["sessions", id, "interrupt"]) => api::sessions::interrupt(ctx, id).await,
        (Post, ["sessions", id, "question", "dismiss"]) => {
            api::sessions::dismiss_question(ctx, req, id).await
        }
        (Post, ["sessions", id, "reviews", review, "pass-on"]) => {
            api::sessions::pass_on(ctx, id, review).await
        }
        (Post, ["sessions", id, "stop"]) => api::sessions::stop(ctx, id).await,
        (Post, ["sessions", id, "move"]) => api::sessions::move_off(ctx, id).await,
        (Post, ["sessions", id, "resume"]) => api::sessions::resume(ctx, req, id).await,
        (Post, ["sessions", id, "take-over"]) => api::sessions::take_over(ctx, id).await,
        (Get, ["sessions", id, "events"]) => api::sessions::events(ctx, req, id).await,
        (Get, ["sessions", id, "retrospectives"]) => {
            api::retrospectives::session_list(ctx, id).await
        }
        (Get, ["sessions", id, "ws"]) => api::sessions::websocket(ctx, req, id).await,
        (Post, ["sessions", id, "attachments"]) => {
            api::attachments::upload_to_session(ctx, req, id).await
        }
        (Get, ["sessions", id, "attachments"]) => api::attachments::list(ctx, id).await,
        (Get, ["sessions", id, "attachments", file]) => {
            api::attachments::download(ctx, req, id, file).await
        }
        (Get, ["sessions", id, "images", image]) => {
            api::kept_images::download(ctx, id, image).await
        }
        (Get, ["sessions", id, "diff"]) => api::sessions::diff(ctx, req, id).await,
        // Published screenshots: anyone with a link reads it.
        (Get | Head, ["published", token, ..]) => api::published::serve(ctx, req, token).await,
        (Delete, ["published", token, ..]) => api::published::delete(ctx, token).await,
        (Put, ["sessions", id, "follow"]) => api::sessions::follow(ctx, id).await,
        (Delete, ["sessions", id, "follow"]) => api::sessions::unfollow(ctx, id).await,
        (Get, ["sessions", id, "shares"]) => api::sessions::shares(ctx, id).await,
        (Post, ["sessions", id, "shares"]) => api::sessions::add_share(ctx, req, id).await,
        (Delete, ["sessions", id, "shares", user]) => {
            api::sessions::remove_share(ctx, id, user).await
        }

        // Claude credentials
        (Get, ["me", "claude"]) => api::claude::list(ctx).await,
        (Post, ["me", "claude", "token"]) => api::claude::add_token(ctx, req).await,
        (Post, ["me", "claude", "on-runners"]) => api::claude::add_on_runners(ctx, req).await,
        (Post, ["me", "claude", "login"]) => api::claude::start_login(ctx).await,
        (Get, ["me", "claude", "login", id]) => api::claude::job(ctx, id).await,
        (Post, ["me", "claude", "login", id, "code"]) => {
            api::claude::submit_code(ctx, req, id).await
        }
        (Post, ["me", "claude", id, "default"]) => api::claude::set_default(ctx, id).await,
        // Linear accounts
        (Get, ["me", "linear"]) => api::linear::mine(ctx).await,
        (Delete, ["me", "linear", organization]) => api::linear::unlink(ctx, organization).await,
        (Patch, ["me", "claude", id]) => api::claude::update(ctx, req, id).await,
        (Delete, ["me", "claude", id]) => api::claude::remove(ctx, id).await,
        // Notifications
        (Get, ["me", "notifications"]) => api::notifications::get(ctx).await,
        (Patch, ["me", "notifications"]) => api::notifications::update(ctx, req).await,
        (Post, ["me", "notifications", "devices"]) => {
            api::notifications::add_device(ctx, req).await
        }
        (Delete, ["me", "notifications", "devices", id]) => {
            api::notifications::remove_device(ctx, id).await
        }
        (Post, ["me", "notifications", "test"]) => api::notifications::test(ctx).await,
        // Two-factor sign-in
        (Get, ["me", "two-factor"]) => api::two_factor::get(ctx).await,
        (Patch, ["me", "two-factor"]) => api::two_factor::update(ctx, req).await,
        (Post, ["me", "two-factor", "authenticator"]) => {
            api::two_factor::start_authenticator(ctx, req).await
        }
        (Post, ["me", "two-factor", "authenticator", "confirm"]) => {
            api::two_factor::confirm_authenticator(ctx, req).await
        }
        (Post, ["me", "two-factor", "authenticator", "remove"]) => {
            api::two_factor::remove_authenticator(ctx, req).await
        }
        (Post, ["me", "two-factor", "recovery-codes"]) => {
            api::two_factor::new_recovery_codes(ctx, req).await
        }
        // Passkeys
        (Post, ["me", "passkeys", "options"]) => api::passkeys::creation_options(ctx, req).await,
        (Post, ["me", "passkeys"]) => api::passkeys::add(ctx, req).await,
        (Patch, ["me", "passkeys", id]) => api::passkeys::rename(ctx, req, id).await,
        (Delete, ["me", "passkeys", id]) => api::passkeys::remove(ctx, id).await,
        (Patch, ["me", "emails", email]) => {
            api::emails::update(ctx, req, &http::decode(email)).await
        }
        (Delete, ["me", "emails", email]) => api::emails::remove(ctx, &http::decode(email)).await,
        (Put, ["me", "workspace-order"]) => api::workspaces::order(ctx, req).await,
        (Put, ["me", "avatar"]) => api::avatars::set_mine(ctx, req).await,
        (Delete, ["me", "avatar"]) => api::avatars::remove_mine(ctx).await,
        (Get, ["users", id, "avatar"]) => api::avatars::user(ctx, req, id).await,
        (Get, ["me", "export"]) => api::account::export(ctx).await,
        (Get, ["me", "deletion"]) => api::account::deletion(ctx).await,
        (Post, ["me", "delete"]) => api::account::delete(ctx, req).await,
        _ => Err(AppError(ApiError::not_found("Endpoint"))),
    }
}

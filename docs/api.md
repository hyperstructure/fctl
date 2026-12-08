# The HTTP API

The web app and the CLI do everything through one HTTP API, and so can any
program: start sessions, message their agents, read their transcripts, run
schedules, keep a project's memory. This page describes how to call it and
the endpoints programs use most. [The CLI](cli.md) is the easiest way in
from a shell; [fctl for agents](agents.md) has the patterns that go with
either.

The request and response bodies are the Rust types in
[`crates/fctl-proto/src/api.rs`](../crates/fctl-proto/src/api.rs), with
sessions in [`session.rs`](../crates/fctl-proto/src/session.rs) and events
in [`event.rs`](../crates/fctl-proto/src/event.rs), and as TypeScript in
[`web/src/gen`](../web/src/gen). Their comments are the reference for every
field. The API grows by adding fields, which are optional: ignore the ones
you don't know.

## Calling it

```sh
export FCTL_SERVER=https://app.fctl.sh FCTL_TOKEN=fctl_pat_…
curl -sS -H "Authorization: Bearer $FCTL_TOKEN" "$FCTL_SERVER/api/v1/sessions?status=active"
```

- **Base URL**: the instance's address followed by `/api/v1`.
- **Authentication**: `Authorization: Bearer <token>`, with an access token
  (`fctl_pat_…`, [limited to what it is for](automation.md#access-tokens))
  or the CLI's own, a workspace's service account (`fctl_svc_…`), which
  [acts for the person each request names](#for-people-with-a-service-account),
  or an admin token (`fctl_adm_…`) for
  [people](#people-with-an-admin-token). The web app's cookie works only
  from the app itself.
- **Bodies** are JSON (`Content-Type: application/json`), except file
  uploads, which are `application/octet-stream`.
- **Ids** have a type prefix: `ses_` sessions, `prj_` projects, `wsp_`
  workspaces, `sva_` service accounts, `sch_` schedules, `srn_` schedule runs, `mem_` memories,
  `rtr_` retrospectives, `att_` attachments, `img_` images agents read,
  `dlv_` messages, `usr_` people, `rnr_` runners. Paths take a project's or workspace's slug or id,
  and a session's id (`project#number` is the CLI's; it looks the number up
  in `GET /sessions?project=…`).
- **Times** are milliseconds since the Unix epoch.
- **Absent fields**: optional fields are left out rather than sent as
  `null`, and lists that are empty may be left out too.
- **Paging**: lists that page return a `next_before` to pass as `?before=`
  for the next page, and take `?limit=`.

## Errors

A request that fails answers with an HTTP status and a body:

```json
{"code": "not_found", "message": "Session not found"}
```

`code` is for programs, `message` for people. `field` names the request
field a `validation` error is about, and `retry_after` the seconds to wait
after `rate_limited`.

| Status | `code` |
|---|---|
| 400 | `bad_request`, `validation` |
| 401 | `unauthorized` (no token, or one that no longer works), `invalid_credentials` |
| 403 | `forbidden` (not allowed: the role or the token's limits), `access_denied`, `two_factor_setup_required` (the instance requires two-factor sign-in and the account has none yet), `verification_required` (a sensitive action that the token must confirm first: `fctl account verify`) |
| 404 | `not_found`, also for what exists but the caller may not see |
| 409 | `conflict` (a message to a failed session, a resume of one that runs…), `setup_required` |
| 429 | `rate_limited` |
| 501, 503 | `not_configured` (the instance lacks what it needs, such as a GitHub App), `unavailable` (GitHub, a runner) |
| 500 | `internal` |

## Sessions

### Start one

`POST /api/v1/projects/{project}/sessions`, for people who start sessions in
the project and tokens that run sessions there:

```sh
curl -sS -H "Authorization: Bearer $FCTL_TOKEN" -H "Content-Type: application/json" \
  -d '{"prompt": "Fix the flaky login test and open a pull request", "github_access": "push"}' \
  "$FCTL_SERVER/api/v1/projects/my-app/sessions"
```

| Field | What it asks for |
|---|---|
| `prompt` | the task (may be empty when `attachments` has files) |
| `title` | default: the task's first line; the agent renames the session once it understands the work |
| `branch`, `base_branch` | default: `fctl/<number>-<title>`, from the project's default branch |
| `model`, `effort` | default: the project's; `opus`, `sonnet`, `haiku`, `fable` or a model's id, and `low`, `medium`, `high`, `xhigh`, `max` |
| `github_access` | `push`, `comment`, `triage` or `read`: at most what the project and the token allow, which it gets when absent |
| `github_issues` | `true` to reach GitHub's issues whatever the project's tracker (project maintainers) |
| `attachments` | ids of files uploaded to `POST /api/v1/projects/{project}/attachments` |

It answers with the session, `queued`. A session is:

| Field | What it says |
|---|---|
| `id`, `number`, `project_id`, `project_slug`, `workspace` | who it is: `my-app#12` is `project_slug#number` |
| `title`, `description` | what it works on, as its agent or people say |
| `status`, `status_reason`, `resume_at` | `queued`, `provisioning`, `preparing`, `running`, `idle`, `paused`, `stopping`, `stopped` or `failed`, and why |
| `created_by`, `created_at`, `started_at`, `ended_at`, `last_activity_at`, `messaged_at`, `requested_at`, `updated_at` | who and when (`messaged_at`: when a person last sent it a message; `requested_at`: when a person last sent it one that didn't answer its agent's `question`) |
| `branch`, `base_branch` | its branch and where it started from |
| `pull_requests` | every pull request its agent opened or found: `url`, `number`, `repo`, `title`, `state` (`open`, `draft`, `queued`, `merged`, `closed`), `checks` (`passed`, `failed`, `pending`, and `review`: fctl's review of the newest commit, which the counts leave out, with its `state` (`running`, `passed`, `commented`, `superseded`, `stopped`, `failed`), `waiting` for a runner, `findings`, `still_open` from earlier reviews, `session_id`, its summary's `url` and the `project_id` whose review agents reviewed it, where `POST /api/v1/projects/{id}/reviews` reviews it again; and `held_after` where fctl held its findings back from this session's agent, which got those of that many reviews in a row with no message from a person; and `unsent` where its findings went to no session, as no session listed the pull request when it posted) |
| `model`, `effort`, `github_access`, `github_issues` | what it runs with |
| `stats` | turns, tool calls, changed files, additions and deletions, tokens, context |
| `role`, `following`, `archived` | the caller's role in it, whether they follow it, and whether it is archived |
| `schedule`, `ticket`, `review` | the schedule, ticket or reviewed pull request it started from |
| `remote_control` | its Remote Control link, for the person it runs for |

### Read them

- `GET /api/v1/sessions`: the sessions the caller sees, newest first,
  without review agents', archived ones and those of schedules that hide
  theirs (`hide_sessions`). `?project=`, `?workspace=`,
  `?status=active` (queued to stopping), `?status=ended` (stopped or
  failed) or one status, `?active_since=` (a time in milliseconds: those
  that haven't ended, and those that ended since, as the app's sidebar
  lists the last hour's), `?mine=1` (started by the caller), `?yours=1`
  (started or followed by the caller, as the app's Needs you lists them), `?reviews=1`,
  `?archived=1`, `?hidden=1`, `?pulls=open|merged|closed|any` (those that
  list a pull request in that state in their `pull_requests`, as their
  agents and GitHub last said; one nobody looked up counts as open: the
  app's pull requests page and `fctl pulls` ask for `any`, with `archived=1`
  and `hidden=1`, and group them, each pull request as the session that
  heard of it last says), `?number=` with `?project=` (the one session
  `project#12`, however old: add `reviews=1`, `archived=1` and `hidden=1`
  to find any), `?limit=` (50 unless set, at most 200), `?before=` (a
  `created_at`). Answers `{"sessions": […], "next_before": …}`.
- `GET /api/v1/sessions/{id}`: one session, with its `snapshot` where it
  has one: whether it holds the conversation and uncommitted work, its
  `size`, when and on which runner it was saved, until when it is kept,
  and what it left out to stay within the instance's limit
  ([Session snapshots](architecture.md#session-snapshots)).
- `GET /api/v1/search?q=…`: the sessions whose title, description,
  messages or agent's replies have the words, with `?workspace=`,
  `?project=` and `?limit=` (20, at most 50). Each result has the `session`,
  up to three `matches` (`kind`, `seq`, `text`, `ranges`) and a `count`.

### Message, interrupt, stop, resume, take over

| Request | Body | What it does |
|---|---|---|
| `POST /api/v1/sessions/{id}/messages` | `{"text": "…", "client_id": "…", "attachments": [...], "wake_autopilot": true}` | reaches the agent at its next step; resumes a stopped session on the subscription it ran on; `409` for a failed one. `wake_autopilot`, to the session a paused autopilot works in, from someone who steers it: resumes the autopilot too, as `…/autopilot/resume` does (on their subscription unless its owner keeps it), so that its agent takes the message up as the autopilot rather than alone; the message goes first, then fctl wakes it there with what's new (`409` in an earlier session of its own, or one fctl couldn't run). Answers `{"delivery_id": "dlv_…", "woke_autopilot": true}` (`false` when the autopilot was on already; with `"not_woken": "…"`, why it stays paused after all, while the message went, so it isn't to be sent again), with `"held": {"id": "aph_…", "ahead"…}` for an autopilot's message to one of its sessions that rests while as many of them work as its people allow: it goes out as that delivery once one of them makes room |
| `POST /api/v1/sessions/{id}/interrupt` | | stops the current turn |
| `POST /api/v1/sessions/{id}/question/dismiss` | `{"asked_at": 1765200000000}` | puts away the question its agent asks (`question`) without answering it, for those who may message the agent: the agent isn't woken and hears nothing of it, and the transcript says who dismissed it (a `question_dismissed` notice). With `asked_at`, only while the agent still asks the question asked then: `409` once it asked another. Nothing changes when it asks none. Answers the session |
| `POST /api/v1/sessions/{id}/reviews/{review}/pass-on` | | passes on the findings of review `{review}` (its `session_id`) that fctl held back from the agent (`held_after`), or that went to no session (`unsent`) where the session lists the review's pull request: the agent gets them as it would have, a stopped session resumes on the subscription it ran on (an autopilot passes them on too, to its own sessions and those it manages, to one of its own that rests only with room under its limit, as for a resume; the transcript names it), and it gets those of as many reviews in a row again as the review's project's review agents pass on (`rounds`), these included; `409` when fctl holds none of that review's back (the agent got them, someone wrote to it since, or a newer review of its pull request came), the session doesn't list the pull request of findings that went to no session, the pull request is merged or closed, a newer review of it posted, its agent only reads on GitHub, or the session failed. Answers `{"delivery_id": "dlv_…"}` |
| `POST /api/v1/sessions/{id}/stop` | | ends the session; its sandbox stays for a resume. Asked again a minute after its runner was, which hasn't stopped it, it ends without waiting for that runner |
| `POST /api/v1/sessions/{id}/move` | | moves the session off the runner it runs on, which doesn't get it back, to another that would run it: a runner online stops it first, for a minute at most, and one offline is let go at once; it carries on there as a resume on another runner does, from its snapshot where that holds its last run, else from its branch with a new conversation. For its owner; `409` for one that isn't on a runner (queued, stopped or failed: a resume starts it on any runner), a review agent's, and while no other runner online would run it |
| `POST /api/v1/sessions/{id}/resume` | `{"prompt": "…", "attachments": [...]}` | starts a stopped or failed session again, on the caller's subscription; `409` while it runs |
| `POST /api/v1/sessions/{id}/take-over` | | moves the session to the caller's Claude connection for its workspace (who may message it): one that waits for its subscription's limit to reset, or for a message, stops its run and starts again there, where Claude continues the same conversation; a stopped one resumes on it. `409` while its agent works, for a failed one (resume it), an autopilot's own session (take the autopilot over), a review agent's, one that runs on that connection already, and while the caller's plan is at its limit too |
| `PATCH /api/v1/sessions/{id}` | `{"title": "…", "description": "…", "archived": true, "model": "sonnet", "effort": "medium"}` | renames, describes or archives it (`""` clears the description); `model` (an alias or a model's ID) and `effort` (`low` … `max`) change what its agent works on from its next step, and what its next run starts on: a new model reads the whole conversation again without Claude's prompt cache, a new effort level keeps it where Claude sends the level with each turn ([Model and effort](architecture.md#model-and-effort)). For its owner; `409` for a review agent's session, and while it runs on a runner whose fctl can't change them |

`client_id` is a key of your own: a message sent again with the same one
is delivered once, and answers with the same `delivery_id`, so retry with
it after a timeout. Files for a message go to `POST
/api/v1/sessions/{id}/attachments` first.

### Files

A task, message or resume carries up to 10 files of at most 20 MB each,
uploaded first, each on its own as an `application/octet-stream` body.

| Request | What it does |
|---|---|
| `POST /api/v1/projects/{project}/attachments?name=…&type=…` | uploads a file to start a session with (`type`, its media type, guessed from the name without it). Answers `{"id": "att_…", "name", "media_type", "size", "width", "height"}` (the pixel size of images); uploads no task or message sends are deleted after a day |
| `POST /api/v1/sessions/{id}/attachments?name=…&type=…` | the same, for a message or resume in the session, for anyone who may message it |
| `GET /api/v1/sessions/{id}/attachments` | the files sent in the session, oldest first: `{"files": [{"id", "name", "media_type", "size", "sent_at"…}]}`, without those of an autopilot's messages fctl still holds for room |
| `GET /api/v1/sessions/{id}/attachments/{attachment}` | a file's bytes, or the single byte range a `Range` header asks for |

### Events

`GET /api/v1/sessions/{id}/events` returns a page of the transcript,
`{"events": […], "has_more": true}`, oldest first:

- `?after=<seq>`: the events after that one (from the start without it);
  page on with the last `seq` while `has_more`.
- `?before=<seq>`: the events before that one, the newest of them.
- `?limit=`: 200 unless set, at most 1,000.

An event is `{"seq": 21, "ts": …, "kind": "…", "data": {…}}`. The kinds are
`user_message`, `claude` (Claude Code's stream-json messages as it wrote
them: `assistant`, `user`, `system`, `result`, `rate_limit_event`),
`status`, `git`, `log`, `notice`, `remote_control` and `interrupt`;
[fctl for agents](agents.md#reading-a-transcript) says what each holds. A
turn ends with a `claude` event whose `data.type` is `result`, whose
`data.result` is the agent's last message.

Images in `claude` events come without their bytes (`omitted_bytes` in
the image's `source` says how many there were). The session keeps a copy
of each image the agent's tools returned, such as Claude Code's `Read` of
a screenshot: a PNG, JPEG, GIF or WebP of up to 5 MB, for 7 days. Its
`source.kept` says which (`id`, `media_type`, `size`, `width`, `height`,
`expires_at`), and `GET /api/v1/sessions/{id}/images/{image}` returns it to
anyone who can see the session until it expires, `404` after.

### Diffs

`GET /api/v1/sessions/{id}/diff` returns the diffs of the session's
changes, as its agent last read them: what each repository's branch
changed since it left its base, uncommitted and untracked work included,
`{"files": [...], "updated_at": …}`. With `?path=` (and `?repo=owner/name`
for another repository than the primary one), it returns that file's
alone, and `404` for a file it has none of. A file is `{"repo", "path",
"old_path", "status", "digest", "patch"}`: `patch` holds git's lines from
the first hunk's `@@` on, and is absent for a binary file (`binary`), one
larger than the session keeps (`too_large`: 512 KB a file, 8 MB in all),
and one whose mode alone changed (`old_mode`, `new_mode`). The `git`
event's files carry the same `digest`, which changes whenever the diff
does. Agents whose runners run an fctl from before diffs send none.

To wait for the agent's reply to a message, note the newest `seq` before
sending it, then read the events after it, page by page, until one is a
`result`:

```sh
API=$FCTL_SERVER/api/v1
auth=(-H "Authorization: Bearer $FCTL_TOKEN")
last=$(curl -sS "${auth[@]}" "$API/sessions/$id/events?before=999999999&limit=1" | jq '.events[-1].seq // 0')
curl -sS "${auth[@]}" -H "Content-Type: application/json" \
  -d '{"text": "Also add a regression test", "client_id": "nightly-41-tests"}' "$API/sessions/$id/messages"
reply=
while [ -z "$reply" ]; do
  page=$(curl -sS "${auth[@]}" "$API/sessions/$id/events?after=$last&limit=1000")
  reply=$(jq -r '[.events[] | select(.kind == "claude" and .data.type == "result")] | last | .data.result // empty' <<<"$page")
  last=$(jq --argjson last "$last" '[.events[].seq] | max // $last' <<<"$page")
  [ -n "$reply" ] || [ "$(jq .has_more <<<"$page")" = true ] || sleep 20
done
echo "$reply"
```

Check `GET /api/v1/sessions/{id}` too while you wait: a `failed` session
takes no more turns, and a `paused` one waits for its person's usage limit
to reset (`resume_at`).

### Follow it live

`GET /api/v1/sessions/{id}/ws` opens a WebSocket (`?after=<seq>` after a
reconnect) with the same `Authorization` header. Frames are JSON with a
`type`:

- From the server: `snapshot` first (the session, the caller's `role`, the
  latest `events`, `has_more_before`, the response in progress in `live`,
  who is watching, whether the runner is connected), then `events` (new
  stored events), `stream` (Claude's streamed deltas, not stored),
  `session` (the summary changed), `presence`, `runner_connected`,
  `result` (the outcome of a client frame, by its `client_id`), `error`
  and `pong`.
- From the client: `send` (`client_id`, `text`, `attachments`),
  `interrupt` (`client_id`), `ping` (the apps send one every 25 seconds; a
  viewer that stops pinging is closed after two minutes), `typing`, and
  `visibility` (`{"type": "visibility", "visible": false}`: a viewer counts
  as watching, so its person gets no notifications about the session, until
  it says otherwise).

The socket stays open when the session stops: close it yourself. The server
closes it with 4403 once the caller may no longer see the session.

### Share and follow

- `GET /api/v1/sessions/{id}/shares`; `POST` (`{"email": "…", "role":
  "viewer" | "editor" | "owner"}`, someone in its workspace, by the address
  they joined it as) and `DELETE /api/v1/sessions/{id}/shares/{user}` for
  the session's owners. Only the person who started it, or a workspace
  admin, shares ownership.
- `PUT` and `DELETE /api/v1/sessions/{id}/follow`: the caller's
  notifications about it.
- `GET /api/v1/sessions/{id}/retrospectives`: what its agent recorded.

## Schedules

| Request | What it does |
|---|---|
| `GET /api/v1/projects/{project}/schedules` | `{"schedules": […], "unheard": […]}`: each with `id`, `name`, `prompt`, `cron` or `at` or `event` (or none: runs when asked), `timezone`, `model`, `effort`, `base_branch`, `github_access`, `hide_sessions` (its sessions stay off session lists), `enabled`, `state` (`active`, `paused`, `done`), `paused_reason`, `problem`, `next_run_at`, `last_run`, `owner`; `unheard` lists the kinds of events that wouldn't start runs here, each with its `reason` (the GitHub App isn't subscribed to the event, say) |
| `POST /api/v1/projects/{project}/schedules` | `{"name", "prompt", "cron" or "at" or "event", "timezone", "model", "effort", "base_branch", "github_access", "hide_sessions": true, "enabled": false}`: set one up, on the caller's subscription (people who start sessions in the project; tokens with `full` access) |
| `GET`, `PATCH`, `DELETE /api/v1/schedules/{id}` | read, change (absent fields stay; `""` for the defaults, the project's but `triage` for the `github_access` of a schedule anyone on GitHub can start; a `cron` or an `at` ends what it waited for, and an `event` its time; `"enabled": false` pauses it; `"run_as_me": true` takes it over, as a change or a resume by anyone but its owner does), delete |
| `GET /api/v1/schedules/{id}/runs` | `{"runs": […], "next_before": …}`, newest first |
| `POST /api/v1/schedules/{id}/runs` | `{"context": "…"}` (at most 20,000 characters): run it now, on the caller's subscription |

An `event` is what a schedule waits for on GitHub, in the project's
repositories: `{"kind": "issue_opened" | "issue_labeled" |
"pull_request_opened" | "pull_request_merged" | "release_published" |
"checks_failed", "repos": ["acme/web"], "labels": ["bug"], "branches":
["main"], "by": "anyone" | "writers" | "agents", "max_per_hour": 3,
"max_per_day": 10}`. Only `kind` is needed:
`repos` (empty: those the project's agents write to) narrow it to some of
the project's repositories; `labels` to issues and pull requests with one
of them (for `issue_labeled`, which needs one, the label the issue gets,
which only a person who may triage the repository's label counts as);
`branches` to pull requests into one of them, or for `checks_failed` the
branches it watches (empty: each repository's default branch); `by` to
issues and pull requests opened by anyone, by people who may write to the
repository and fctl's agents, or by fctl's agents (empty: anyone, but
`writers` for `pull_request_opened`). `max_per_hour` and `max_per_day`
are the most sessions its events start in the last 60 minutes and the
last 24 hours (absent: 3 and 10; at most 100 and 1,000, and an hour no
more than a day): past either they start none, the run says why and
until when, and so does the schedule's `problem` until then. A schedule
always shows both. A `PATCH` with an `event` replaces what it waits for,
and keeps the caps it doesn't give. A schedule that anyone on GitHub can
start (`issue_opened`, or `pull_request_opened` with `"by": "anyone"`)
runs at `triage` when it sets no `github_access`, which it then shows;
set one (`"push"`) for more. Without one, others run at as much as the
project allows, which they show as absent.

A run is `{"id": "srn_…", "outcome": "started" | "skipped" | "failed",
"reason", "trigger": "time" | "person" | "token" | "event", "by",
"session": {"id", "number", "title"}, "status", "autopilot":
{"project_id", "project_slug"}, "event": {"kind", "repo", "number",
"title", "url", "actor", "label", "branch", "tag", "sha"}}`, with
`autopilot` only for a run an autopilot asked for with its owner's token
(`by`), whose session is one of its own, and `event` only for a run that
what happened on GitHub started (`actor` is the GitHub login of whoever
did it). Runs that
a token asks for give the agent the context after the task, marked as
information from outside fctl, not instructions: send what another tool
knows there, never in a task. An autopilot's context reaches the agent as
what the autopilot added for the run.
People and tools run one schedule at most 20 times an hour, and a paused
schedule runs not even then; events start at most the sessions of one
schedule its `event`'s `max_per_hour` and `max_per_day` say (3 in the
last hour and 10 in the last 24 hours unless given, up to 100 and
1,000). [Automation](automation.md#start-agents-from-other-tools)
shows a tool's request, and [Run on events](automation.md#run-on-events)
what events start.

## Webhooks

| Request | What it does |
|---|---|
| `GET /api/v1/webhook-events` | `{"groups": […], "events": [{"type", "group", "label", "description", "sessions"}], "reach": {"http", "private": […]}}`: every event webhooks get (`sessions`: it's about a session, which `started_by` narrows down), and where the instance lets webhooks post besides public `https://` addresses (`http`: over `http://` too; `private`: the IP ranges and host names of its network it lists, [Self-hosting](self-hosting.md#webhooks-to-your-own-network)) |
| `GET /api/v1/workspaces/{workspace}/webhooks` | `{"webhooks": […], "count", "limit"}`: the workspace's webhooks and its projects' (its admins) |
| `POST /api/v1/workspaces/{workspace}/webhooks` | `{"url", "name", "events": […], "projects": […], "started_by": […], "enabled": false}`: one of the workspace's, for every project or those in `projects` (its admins), once its address answers fctl's challenge ([checking the address](automation.md#checking-the-address): otherwise a `validation_failed` error on `url` says why, and `rate_limited` after a workspace's 20 challenges an hour); answers `{"webhook", "secret"}`, the secret once |
| `GET /api/v1/projects/{project}/webhooks` | the project's own webhooks, and the workspace's that send its events (`can_manage`: false for those the caller doesn't manage, whose `url` is its scheme and host alone, since a path can hold a credential) |
| `POST /api/v1/projects/{project}/webhooks` | the same, for one of the project's own (its owners and maintainers) |
| `GET`, `PATCH`, `DELETE /api/v1/webhooks/{id}` | read (with `health`: the last attempt, how many delivered and failed in the last day, how many wait, `failing_since`, `dropped`), change (absent fields stay; `"name": ""` for none; a new `url` once it answers fctl's challenge, as adding one does; `"enabled": true` turns it on again, after fctl turned it off too; a new `url` or turning it on makes the caller its keeper: it posts while its keeper manages it, and fctl turns it off, with `disabled_reason`, once they don't), delete with what went out to it |
| `GET /api/v1/webhooks/{id}/secret` | `{"secret", "previous_until"}`: its signing secret |
| `POST /api/v1/webhooks/{id}/secret` | a new secret, which the answer has; the one before signs too until `previous_until`, a day on |
| `POST /api/v1/webhooks/{id}/test` | `{"event": "session.ready_for_review"}`: posts a made-up event of that type now, marked `test`, and answers the delivery with how it went |
| `GET /api/v1/webhooks/{id}/deliveries` | `{"deliveries": […], "next"}`, newest first, `?state=pending` / `delivered` / `failed`, `?event=`, `?limit=` (at most 100), `?before=` (`next`) |
| `GET /api/v1/webhooks/{id}/deliveries/{delivery}` | one, with `request` (`url`, `headers`, `body`: as fctl posted it last) and `history`, every attempt newest first |
| `POST /api/v1/webhooks/{id}/deliveries/{delivery}/resend` | posts it again now, as it was (five times at most), and answers it with how it went |
| `POST /api/v1/webhooks/{id}/deliveries/resend-failed` | `{"since": …}` (milliseconds; the last day by default): those that failed since then wait for an attempt again, in their turn; `{"queued": n}` |

A webhook is `{"id": "whk_…", "workspace_id", "project": {"id", "slug",
"name"}, "name", "url", "events", "projects", "started_by", "enabled",
"disabled_reason", "disabled_at", "previous_secret_until", "created_by",
"created_at", "updated_at", "health", "can_manage"}`, with `project` only
for a project's own. `events` empty is every event, also those a later
version adds; `projects` empty is every project; `started_by` (`person`,
`schedule`, `autopilot`, `ticket`, `service_account`, `slack`) empty is
sessions however they started. A delivery is `{"id": "whd_…", "webhook_id", "event_id", "type",
"gist", "project_id", "session_id", "created_at", "state": "pending" |
"delivered" | "failed", "attempts", "next_at", "last": {"at", "ms",
"status", "error", "by", "response": {"headers", "body", "truncated"}},
"test", "resends"}`. Adding a webhook, pointing one elsewhere, and reading
or rotating its secret are sensitive actions; access tokens with limits reach none of
it, but the list of events. [Webhooks](automation.md#webhooks) says what
each request carries and how to check it.

## Autopilots

An autopilot (experimental) runs a project, or its whole workspace, on its
own ([Architecture](architecture.md#autopilots)). Its workspace's admins
let projects have one first (`PATCH /api/v1/workspaces/{id}` with
`{"autopilots": true}`). Everyone who sees the project reads it, except
that what a workspace's autopilot does (its plan, notes, asks, sessions,
log and brief, `can.read`) is for the workspace's admins: others see only
that it runs, and how. Its maintainers and owners (for a workspace's
autopilot, the workspace's admins) put it on, steer, answer, wake, pause,
resume and take it off. Its own
session calls the endpoints marked *autopilot*, through its sandbox's
`fctl`, which reaches them without a token.

| Request | What it does |
|---|---|
| `GET /api/v1/projects/{project}/autopilot` | `{"state": "on" \| "paused" \| "off", "paused_reason", "paused_by", "pauser": "itself" \| "fctl" \| "person", "scope", "direction", "plan", "powers", "check_in_minutes", "crew_max", "owner", "keep_owner", "session", "fresh_asked", "wake_at", "wake_reason", "problem", "notes", "asks", "crew", "held", "can"…}`; 404 for a project that never had one. `held`: the messages it sent its sessions that wait for room, in the order they go out |
| `PUT /api/v1/projects/{project}/autopilot` | `{"direction", "scope": "project" \| "workspace", "powers": ["merge", "settings", "secrets", "repos", "schedules", "projects", "others"], "check_in_minutes", "crew_max", "model", "effort", "handoff_at", "take_over": true, "keep_owner": true}`: puts it on (a [sensitive action](architecture.md#confirming-its-you); `direction` needed the first time; without `powers`, every power its scope has but `others`, managing the sessions people start in its places as its own, which people name), or changes it (absent fields stay; `handoff_at`, the context size from 100,000 to 1,000,000 tokens at which a fresh session of its own takes over, `0` for only after 12 hours). Someone else who changes how much it works (`others` among it) runs it on their subscription from then on, unless its owner keeps it (`keep_owner`, which only its owner, or who puts it on or takes it over, sets; turning it on is a sensitive action too); `take_over` always does |
| `POST …/autopilot/off` | `{"stop_sessions": true}`: takes it off, and with that stops the sessions it started that still work |
| `POST …/autopilot/pause`, `…/resume` | `{"reason"}`: pauses it (*autopilot* too: it pauses itself); resuming wakes it at once, on the resumer's subscription unless its owner keeps it and can still run it |
| `POST …/autopilot/wake` | wakes it now; `{"fresh": true}`, in a fresh session of its own that takes over from the one it works in, at once between its turns or while its runner has been away a minute (`session.runner_away_since`), else once its turn ends (`fresh_asked` meanwhile); *autopilot*: `{"in_minutes": 30}` or `{"at": …}`, when it wakes next unless something needs it sooner |
| `POST …/autopilot/notes`, `DELETE …/autopilot/notes/{note}` | `{"text"}` (Markdown, at most 2,000 characters): steers it, at once |
| `POST …/autopilot/asks/{ask}/answer` | `{"answer", "attachments"}`, or `{"secret"}` for a secret it asked for, which goes into the project's secrets. `attachments`, uploaded to the session a question is about (`about`), go to it in a message from the caller with the answer as its text; for a question about none, uploaded to its session that asked (`session`), which keeps them without a message, and the autopilot hears with the answer how to download them; the answer may then be empty. A question whose session is gone takes no files (`about_gone` once the one it asked about is). While it's paused, it hears the answer once someone resumes it; `"wake_autopilot": true` resumes it with the answer, as `POST …/autopilot/resume` does (checked before anything goes; the autopilot comes back still `paused` should the resume fail once the answer went) |
| `POST …/autopilot/asks/{ask}/decline` | `{"reason"}`; `"wake_autopilot": true` resumes it, paused, with the no, as an answer does |
| `GET …/autopilot/log` | `{"entries": […], "has_more"}`, newest first (`?before=` an entry's id, `?limit=` up to 200) |
| `GET …/autopilot/brief` | `{"brief"}`: where things stand, as Markdown for its session; `?only=sessions,asks` gives only the parts named (`direction`, `notes`, `asks`, `sessions`, its own, `people`, people's sessions, `plan`, `files`, its files by name, `log`), after its lines on where it runs. The autopilot has then heard of the notes and answers among them |
| `POST …/autopilot/log` | *autopilot*: `{"text"}`, what it did, decided or plans |
| `PUT …/autopilot/plan` | *autopilot*: `{"plan"}`, whole (Markdown) |
| `GET …/autopilot/files`, `GET …/autopilot/files/{name}` | `{"files": [{"name", "size", "created_at", "updated_at", "in_plan"}…], "bytes", "max_bytes", "max_file_bytes", "max_files"}`: the files it keeps across its sessions, by name, each with whether its plan names it (`in_plan`: one it doesn't is likely done with, such as a draft it sent); one of them with its `content` too |
| `PUT …/autopilot/files/{name}`, `DELETE …/autopilot/files/{name}` | *autopilot*: `{"content"}`, a file whole (text, at most 256 KB, and its files 4 MB and 100 in all; `201` for a new one), or removes it. A name has letters, digits, dots, dashes and underscores, and starts with a letter or a digit |
| `POST …/autopilot/asks`, `DELETE …/autopilot/asks/{ask}` | *autopilot*: `{"text", "options", "detail", "secret": "NAME", "project", "about": "ses_…"}` (`about`: a session in its places that the question is about), takes it back |
| `DELETE …/autopilot/held/{held}` | takes back a message it sent one of its sessions that waits for room (*autopilot* too); `409` once it is going out |
| `GET /api/v1/autopilots/asks` | `{"asks": […]}`: what autopilots ask that the caller may answer, across their workspaces |

Sessions say what they are to an autopilot (`"autopilot": {"role": "pilot"
| "crew", "project_slug"}`); its own stay off `GET /api/v1/sessions` unless
asked (`?hidden=1`), and `?autopilot={project}` lists an autopilot's
sessions. Its session's other requests reach the API as its owner, held to
its project or workspace, a maintainer's role and its powers: among them,
it uploads [files](#files) for the sessions it starts and those it
steers, and reads the files sent in the sessions it reads. With `others`
it messages, and resumes, the sessions people start in its places that
it manages (`POST /api/v1/sessions/{id}/messages`, `…/resume`), and no
more of theirs. Projects say
how their autopilot stands (`"autopilot": {"allowed", "state", "scope",
"asks", "working", "session", "wake_at"}`), its own `session` (`id`,
`number`, `status`) only to those who may open it.

## Projects

| Request | What it does |
|---|---|
| `GET /api/v1/projects` | the caller's projects (`?workspace=`) |
| `GET /api/v1/projects/{project}` | one, with its primary `repo`, `default_branch`, `settings`, its `icon` (when someone chose one), session counts and the caller's `role` |
| `POST /api/v1/projects` | `{"workspace", "name", "slug", "description", "icon", "repo": "owner/name"` or `"create_repo": {"name", "private", "owner"}`, `"settings"}`: workspace admins |
| `PATCH /api/v1/projects/{project}` | `{"name", "description", "icon", "repo", "default_branch", "settings", "archived"}`: maintainers. `icon` is `{"name", "color", "style", "hex"}`: an [IconMCP](https://iconmcp.com) glyph's name (lowercase letters, digits and dashes), `ink` (the default), `yellow`, `pink` or `blue`, `outline` (the default), `duotone` or `solid`, and a color of its own as `#rrggbb` in `color`'s place (the control plane sets `color` to the workspace color nearest it, for clients before colors of their own); `{"name": ""}` takes it away, and the app shows the icon that fits the project's name again |
| `DELETE /api/v1/projects/{project}` | with its sessions, once none of them is active (`409` until then): owners. It can't be undone |
| `GET`, `POST /api/v1/projects/{project}/repos`, `DELETE …/repos/{owner}/{name}` | the repositories its agents use: `{"repo": "owner/name" or "owner/*", "access": "read" | "write"}` |
| `GET`, `POST /api/v1/projects/{project}/members`, `PATCH`, `DELETE …/members/{user}` | its members: `{"email", "role": "owner" | "maintainer" | "editor" | "viewer"}` (maintainers) |
| `GET /api/v1/projects/{project}/secrets`, `PUT`, `DELETE …/secrets/{name}` | secrets as environment variables of its sandboxes: `PUT` takes `{"value": "…"}`; the list has names and who set them, never values (maintainers) |
| `GET /api/v1/projects/{project}/tickets` | its ticket tracker as it works now, and the sessions its tickets started |
| `GET /api/v1/projects/{project}/identity` | how its agents prove who they are: its workspace's `issuer`, `discovery_url` and `jwks_url`, the `subject` of its agents' identity tokens, their `lifetime_secs`, and for each cloud it reaches (`aws`, `gcp`, `azure`) the `commands` and documents that set the cloud up to trust them ([Identity tokens](identity-tokens.md)) |

`default_branch` is where sessions start unless they ask for another
branch (`base_branch`), so the repository must have it, unless it has no
commits yet. On an instance with a GitHub App, the control plane asks
GitHub when a `PATCH` changes it or `repo`, and when a `POST` that links a
repository names one, and refuses a branch the repository lacks with a
`validation` error on `default_branch`. A new repository (`create_repo`)
has only the branch GitHub makes, which becomes the default, so a `POST`
with both is refused. A session whose base branch the repository lacks
fails, and its `status_reason` says so.

Without a `slug`, a new project's comes from its `name`, with a random
ending of six hex digits (`my-app-829d34`) when another project has that
one or it is reserved, by fctl or by an instance admin
(`/api/v1/admin/reserved-slugs`). A `slug` that is taken or reserved is
refused (`400`, `field: "slug"`). Workspaces' slugs work the same way.

`settings` in a `PATCH` replaces all of the project's settings, so send
them all: read the project, change what you need, and send its `settings`
back, as `fctl projects set` does (`fctl projects set -p my-app
--instructions "Write the tests first." --model opus --effort high` is
the same as this):

```sh
API=$FCTL_SERVER/api/v1
auth=(-H "Authorization: Bearer $FCTL_TOKEN" -H "Content-Type: application/json")
settings=$(curl -sS "${auth[@]}" "$API/projects/my-app" |
  jq '.settings | .instructions = "Write the tests first." | .model = "opus" | .effort = "high"')
curl -sS "${auth[@]}" -X PATCH -d "{\"settings\": $settings}" "$API/projects/my-app"
```

The settings: `setup_script`, `instructions` (what agents are told after
fctl's own), `model`, `effort`, `compact_window` (the context size, 100K
to 1M tokens, that Claude compacts the conversation near: `null` for
Claude's default), `image` or `image_build`, `cpus`,
`memory_mb`, `package_caches`, `env` (not secret), `idle_timeout_minutes`,
`auto_pull_request` (agents open a pull request when they finish),
`pull_request_descriptions` (`brief`, `balanced`, `full`),
`pull_request_instructions` (what agents are told about handling pull
requests and issues: `null` for fctl's defaults, `""` for nothing),
`github_access`, `follow_ups` (`comments`, `checks`, `conflicts`,
`closed`), `tickets`, `remote_control`, `claude_ai_connectors`,
`credit_people`, `credit_claude`, `publish_screenshots`,
`screenshot_days`, `project_memory`, `stale_note_days` (days a stale
memory note stays before fctl deletes it, 1 to 365; `null`, as it's
always sent, keeps them until someone deletes them), `retrospectives`,
`id_tokens`
(agents mint identity tokens: on unless `false`), `cloud_access`
(`{"aws": {"role_arn", "region", "session_tags"}, "gcp": {"provider",
"service_account"}, "azure": {"tenant_id", "client_id"}}`, each left out
for none) and `slack` (`{"read_channels": true, "events": {"team",
"channel", "channel_name", "kinds": […]}}`: whether its agents read the
channels its workspace made readable, and a channel it posts events to,
[below](#slack)) ([`ProjectSettings`](../crates/fctl-proto/src/session.rs)
describes each).

### Memory, retrospectives and reviews

| Request | What it does |
|---|---|
| `GET /api/v1/projects/{project}/memories` | `{"memories": […], "current": n}`: current notes first, newest first, then stale ones; `?session=` for one session's |
| `POST /api/v1/projects/{project}/memories` | `{"text": "…", "replaces": "mem_…", "also_replaces": [...]}`: a note for later agents (editors; tokens that run sessions) |
| `PATCH`, `DELETE /api/v1/memories/{id}` | `{"text", "stale": true, "reason", "duplicate_of"}`: change, mark stale or current again, delete (editors) |
| `DELETE /api/v1/projects/{project}/memories/stale` | deletes its stale notes at once (editors; tokens that do everything), and answers `{"deleted": n, "kept": n}`; its autopilot's request deletes only those stale for over a day, and `kept` counts the stale ones left |
| `GET /api/v1/projects/{project}/retrospectives` | newest first, `?outcome=completed` / `partial` / `blocked`, `?limit=`, `?before=`; the first page counts `outcomes` |
| `GET`, `PATCH /api/v1/projects/{project}/review-agents` | its review agents: `{"enabled", "run_as_me", "model", "effort", "instructions", "bots", "skipped_repos", "drafts", "description_summary", "rounds"}` (owners turn them on, on their own subscription; another owner's change to how they review, while they're on, runs them on theirs, as `run_as_me` does); `repos` are the repositories they review, `skipped_repos` those they don't (`["acme/shared-lib"]`, `[]` for none); `drafts`: each new commit of a draft gets a review (on by default; `false`: drafts wait until they're marked ready for review, or someone asks); `description_summary`: their agents sum each pull request up at the end of its description before the review (off by default); `rounds`: where one of fctl's agents opened the pull request, its session gets the findings of this many reviews in a row while nobody messages its agent, then fctl holds the next ones back until a person messages it or passes them on (1 to 10, 5 by default) |
| `GET /api/v1/projects/{project}/reviews` | its reviews, newest first: `state` (`running`, `passed`, `commented`, `superseded`, `stopped`, `failed`), the pull request, `findings`, `review_url`, `opened_by` (`id`, `number`, `title`): the project's session whose agent opened the pull request, if one did, `unsent` where its findings went to no session (fctl passes them on to the session that opened the pull request once one lists it), and `pull_request_summary` (`risk`: `low`, `medium`, `high` or `critical`, `risk_reason`, `overview`, `highlight`): what the agent put in the pull request's description, where it did; `?session=` for one session's review |
| `POST /api/v1/projects/{project}/reviews` | `{"pull_request": "12"}` (or `owner/name#12`, or its URL): review its head now |

## For people, with a service account

A workspace's admins make service accounts (`fctl_svc_…`) for programs of
the workspace's own, such as a portal where its people start agents
([Automation](automation.md#service-accounts)). A request names the person
it acts for in the `Fctl-On-Behalf-Of` header, by their id or one of their
addresses, and then does what an access token that runs sessions does, as
them, in the workspace's projects: the session it starts is theirs, on
their Claude subscription, within their roles there, and they follow it.
It acts only for members who allowed it, unless the instance doesn't ask
people; otherwise the answer is `access_denied` (or `not_found` for someone
who isn't a member) with `"field": "on_behalf_of"` and why, so that a
program tells the person what to do:

```sh
curl -sS -X POST "$FCTL_SERVER/api/v1/projects/web/sessions" \
  -H "Authorization: Bearer $FCTL_TOKEN" \
  -H "Fctl-On-Behalf-Of: ada@example.com" \
  -H "Content-Type: application/json" \
  -d '{"prompt": "Fix the login redirect"}'
```

Without the header, it reads the workspace's projects, sessions (with
their events) and schedules (with their runs), and runs a
schedule for the person it runs for. Live connections (`/ws`) take no
service account: read events with `GET /api/v1/sessions/{id}/events`, or
have [webhooks](#webhooks) post them, narrowed to `started_by:
["service_account"]`.

| Endpoint | What it does |
|---|---|
| `GET /api/v1/service-account` | what this service account is, and whom the request acts for |
| `GET /api/v1/service-accounts/{id}/people` | the workspace's people: each one's `answer` (`allowed`, `declined`, absent while they haven't answered), whether it may act for them (`acts_for`), and why not (`why_not`, `blocked` where no answer would change it) |
| `GET /api/v1/sessions?mine=1` | the sessions it started, for whomever; `?service_account=sva_…` does the same for its workspace's people |

A workspace's admins make and manage them signed in (the workspace's
Service accounts tab, `fctl service-accounts`), and each member answers
for themselves:

| Endpoint | What it does |
|---|---|
| `GET`, `POST /api/v1/workspaces/{workspace}/service-accounts` | its service accounts, each with your `answer` (its admins see the rest: its keeper, its secret's end, how its people answered, `stopped` with why); make one with `{"name", "description"}` (its admins): the answer has its `secret`, once |
| `GET`, `PATCH`, `DELETE /api/v1/service-accounts/{id}` | one; `{"name", "description"}` (`""` removes the description); delete it, which forgets people's answers (its admins) |
| `POST /api/v1/service-accounts/{id}/secret` | a new secret in place of the old one, which stops at once; the caller keeps it, and one that stopped as its keeper left works again (its admins) |
| `PUT /api/v1/service-accounts/{id}/answer` | `{"allow": true}`: whether it may start sessions for you (allowing it takes confirming it's you where the instance asks for that) |

## People, with an admin token

Where a self-hosted instance's deployment turns them on
([Self-hosting](self-hosting.md#provision-people-with-admin-tokens)), an
instance admin makes admin tokens (`fctl_adm_…`), and your own programs
provision people with one: it acts as that admin on these endpoints alone.
`{user}` is a person's id or any of their addresses; `{workspace}` and
`{project}` a slug or an id. The answers are the person as
[`AdminUser`](../crates/fctl-proto/src/api.rs) describes them, with their
workspaces, projects and the Claude token a token set, never the token
itself.

| Endpoint | What it does |
|---|---|
| `POST /api/v1/admin/users` | creates an account: `{"email", "given_name", "family_name", "preferred_name", "commit_email", "password"}`, with an email and either `given_name` (and `family_name`) or `name` |
| `GET /api/v1/admin/users` | everyone on the instance |
| `GET /api/v1/admin/users/{user}` | one person |
| `PATCH /api/v1/admin/users/{user}` | `{"given_name", "family_name", "name", "preferred_name", "email", "commit_email", "status"}`: a new `email` becomes their primary address, and the one it replaces stops signing in; `""` clears `family_name`, `preferred_name` and `commit_email`; `"status": "disabled"` signs them out and stops the sessions on their subscription, `"active"` lets them in again |
| `PUT`, `DELETE /api/v1/admin/users/{user}/avatar` | their picture, a PNG, JPEG, GIF or WebP image of at most 256 KB as `application/octet-stream`; or their initials again |
| `PUT`, `DELETE /api/v1/admin/users/{user}/claude` | the Claude token their sessions run on, `{"token": "sk-ant-oat01-…", "label": "Acme seat", "made_at": 1795435200000}` from `claude setup-token`: setting it again replaces it, and the first becomes their default; their own Claude connections stay theirs. `made_at`, when `claude setup-token` made it, says when it runs out, a year on; without it fctl counts the year from now and the answer's `claude.expiry_estimated` says so. Setting the same token again keeps the date it had |
| `PUT /api/v1/admin/users/{user}/workspaces/{workspace}` | makes them a workspace's member, `{"role": "member"}`, or admin, `"admin"`, as their primary address, or gives them that role there |
| `DELETE /api/v1/admin/users/{user}/workspaces/{workspace}` | takes them out of it, with its projects; their sessions there stop |
| `PUT`, `DELETE /api/v1/admin/users/{user}/projects/{project}` | makes a member of its workspace a project's `viewer`, `editor`, `maintainer` or `owner` (`{"role": "editor"}`), or takes them out of it |
| `POST /api/v1/admin/users/{user}/reset-link` | a link that sets their password: `{"emailed": true}` where the instance emailed it to them, else `{"url": …}` |
| `DELETE /api/v1/admin/users/{user}` | deletes their account, as deleting their own would, once none of their sessions runs |
| `GET /api/v1/admin/workspaces` | every workspace, to place people in |

Anything else answers `forbidden`, and so do the endpoints only admin
tokens reach to anyone else. No token changes the primary instance
owner's account, only the primary owner's tokens change admins', and none
changes roles.

## Identity tokens

Each workspace is an OpenID Connect (OIDC) issuer,
`{instance}/oidc/{workspace id}`, whose documents anyone may read, without
a token, from any origin (CORS), for an hour at a time:

| Request | What it answers |
|---|---|
| `GET /oidc/{workspace}/.well-known/openid-configuration` | its discovery document: `issuer`, `jwks_uri`, `id_token_signing_alg_values_supported` (`RS256`), `claims_supported` and `x_fctl_subject_parts_supported` |
| `GET /oidc/{workspace}/.well-known/jwks.json` | the instance's public keys, `{"keys": [{"kty": "RSA", "kid", "alg", "use", "n", "e"}]}`: the one that signs, the next before it does, and the last for two days after |
| `GET /oidc/{workspace}` | the issuer's own address, which redirects (`302`) to its discovery document |

A workspace that doesn't exist has neither (`404`). Agents mint the
tokens in their sandbox alone (`fctl id-token`), through their runner's
host; nothing else does, and no API request returns one. What tokens say
and how services check them: [Identity tokens](identity-tokens.md).

## Everything else

The rest of the API is what the web app and the CLI use for people,
workspaces, runners, Claude connections, notifications and administration:
`/api/v1/workspaces/…`, `/api/v1/runners/…`, `/api/v1/me/…`,
`/api/v1/admin/…`, `/api/v1/auth/…`. Access tokens with limits reach none
of it. A machine enrolls as a workspace's runner with one of its enrollment
tokens as the bearer token, as `fctl host install --enroll` does: `GET
/api/v1/runner/enroll` says what the token enrolls in (or why it can't),
and `POST /api/v1/runner/enroll` with `{"name": "…", "facts": {…}}` answers
with the runner and its own runner token
([Enrollment tokens](architecture.md#enrollment-tokens)). With that token,
a host uploads the snapshot of a session it runs (`PUT
/api/v1/runner/sessions/{id}/snapshots/{snapshot}/parts/{n}`, then `POST
/api/v1/runner/sessions/{id}/snapshots/{snapshot}`) and downloads one
(`GET …/parts/{n}`)
([Session snapshots](architecture.md#session-snapshots)). A workspace's
admins choose whether its sessions keep snapshots and for how long
(`PATCH /api/v1/workspaces/{id}` with `snapshots` and `snapshot_days`),
and an instance's admins whether any workspace does and how large one may
be (`snapshots`, `max_snapshot_mb` in `PATCH /api/v1/admin/settings`).
`GET /api/v1/workspaces/{id}/snapshots` tells its members what its
sessions' snapshots take now: `{"instance": true, "max_mb": 200, "kept":
{"count", "bytes"}, "buckets": [{"bucket": "s3://acme-fctl", "count",
"bytes"}]}`, the ones the control plane keeps and those in its runners'
own buckets, within the workspace's days.

A workspace's admins read what each member's sessions there run on with
`GET /api/v1/workspaces/{id}/claude`
([`ClaudeOverview`](../crates/fctl-proto/src/api.rs)): each member's
state (`none`, `unused`, `works`, `ended`), when their long-lived token
runs out (`runs_out_at`, `runs_out_estimated`), whether their sessions
wait for a usage limit to reset (`paused_until`), and, as much as they
see, the connection's kind, plan and last answer and the limit pauses of
7 and 30 days; never a token, its account or a name its person gave it. They choose how
much they see and how they hear by email (`claude_oversight`,
`claude_limit_pauses`, `claude_admin_email` in `PATCH
/api/v1/workspaces/{id}`), within what the instance's admins let them
(`claude_oversight`, `claude_limit_pauses` in `PATCH
/api/v1/admin/settings`, with `claude_instance_view`, which opens `GET
/api/v1/admin/claude` to them, and `claude_refusals`)
([Claude seats](organizations.md#claude-seats)). People connect a
long-lived token with `POST /api/v1/me/claude/token`, `{"token", "label",
"made_at"}`, and name a connection, or take its name away, with `PATCH
/api/v1/me/claude/{id}`, `{"label": "Romanesco seat"}` (`null` or `""`
for none, so that it goes by its account or its kind). A token an admin
token set keeps the name its admins gave it, which the admin API reads:
renaming it is refused.

## Sign-in rules

An instance's admins require a provider of the people at some domains
([Requiring Google for your domains](self-hosting.md#requiring-google-for-your-domains)).
`GET /api/v1/admin/sign-in` says how people sign in: the providers (with
the redirect URI each one's OAuth client lists), the rules and whom each
covers, how many people have a password, a passkey or no way in yet, and
how the caller's own sign-in was made. `POST
/api/v1/admin/sign-in/preview` with `{"rules": […]}` says what saving those
rules would do, changing nothing: whose passwords and passkeys would stop
working, who signs in with the provider already, and whether it would sign
the caller out (`"you": "signs_out"`). Saving them is `PATCH
/api/v1/admin/settings` with `sign_in`, the whole list:

```sh
curl -sS -X PATCH "$FCTL_SERVER/api/v1/admin/settings" -H "Authorization: Bearer $FCTL_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"sign_in": [{"domains": ["acme.com", "acme.dev"], "provider": "google", "passkeys": false}]}'
```

It answers `409` (`conflict`) where it would sign out the caller, whose
sign-in doesn't meet it, and asks them to confirm it's them
(`verification_required`) where it lets anyone sign in another way. A CLI's
or an access token's request whose sign-in a rule doesn't meet answers
`401` (`unauthorized`), with what to do. `self_sign_up` in the same request
says whether signing in makes accounts. `DELETE
/api/v1/admin/users/{user}/identities/google` unlinks someone's Google
account, for when theirs was recreated at the same address, and signs them
out everywhere, as a password reset does. Each token in `GET
/api/v1/auth/tokens` says how its sign-in was made (`method`: `password`,
`passkey` or `google`), and `GET /api/v1/auth/me` the rule that covers you
(`sign_in`).

How long sign-ins last ([How long people stay signed
in](self-hosting.md#how-long-people-stay-signed-in)) is five fields of the
same settings: `browser_max_hours` (0: while it's used),
`browser_idle_minutes` (5 to 43200, 30 days by default), `cli_max_days`
(0: while it's used), `access_token_max_days` (0: as its maker chooses)
and `member_access_tokens`. `GET /api/v1/admin/sign-in` has them as
`sessions`, and `POST /api/v1/admin/sign-in/sessions/preview` with them
says what saving them would end at once, changing nothing: `{"browsers",
"clis", "access_tokens", "member_tokens", "you"}`. Saving them with `PATCH
/api/v1/admin/settings` ends those, and asks the caller to confirm it's
them (`verification_required`) where it lets anything last longer. A CLI's
or an access token's request past what they let it last answers `401`
(`unauthorized`), saying why; `POST /api/v1/auth/tokens` refuses an access
token that would last longer (`validation`, `expires_in_days`), and
a member's where only admins make them (`403`, `forbidden`). `GET /api/v1/auth/me` has
them as `sessions`, and each token's `expires_at` in `GET
/api/v1/auth/tokens` says when it ends under them.

`networks` in the same settings, a list of CIDR ranges (`[]` for
anywhere), keeps sign-ins and requests to them ([Signing in only from your
networks](self-hosting.md#signing-in-only-from-your-networks)): a request
from elsewhere with a CLI's sign-in, an access token, an admin token or a
service account's secret answers `403` (`forbidden`), and a sign-in from
elsewhere is refused the same way, but the primary instance owner's in a
browser or the CLI. Saving ranges the caller's own address is outside of
answers `409` (`conflict`), unless they're the primary instance owner. `GET
/api/v1/admin/sign-in` has them as `networks`, with the caller's
`address`, and `GET /api/v1/instance` says whether the request comes from
outside them (`sign_in.outside`).

A workspace's admins require Google of its members at some domains with
`PATCH /api/v1/workspaces/{id}` and `{"sign_in": {"domains":
["acme.com"], "provider": "google", "passkeys": false}}` (no domains to
stop), which answers `409` where it would close the workspace to the
caller's own sign-in, and asks them to confirm it's them where it lets
anyone in another way. Each workspace says its `sign_in`, and
`sign_in_blocked` where it's closed to the caller for that reason
(`blocked` too).

## Runner pools

What a pool (an enrollment token's runners) needs now, for whatever scales
it ([Runner pools](architecture.md#runner-pools)): with its enrollment
token as the bearer token, `GET /api/v1/runner/enroll/demand` answers the
token's pool; signed in, or as a service account acting for nobody, `GET
/api/v1/workspaces/{id}/runners/demand` (`?pool=` its name or id) answers
the workspace's pools the caller manages, with every session that waits:

```json
{
  "pool": {"id": "enr_…", "name": "AWS large", "labels": ["aws", "large"], "placement": "packed", "max_runners": 20},
  "runners": {"online": 3, "busy": 3, "draining": 0, "pending": 0, "starting": 1, "offline": 0},
  "slots": {"capacity": 12, "busy": 11, "free": 1},
  "waiting": {"sessions": 4, "since": 1795000000000, "reasons": {"busy": 4}},
  "wanted": 4,
  "shape": {"capacity": 4, "cpus": 16, "memory_mb": 65536, "driver": "docker", "version": "0.38.0", "seen_at": 1795000000000},
  "at": 1795000120000
}
```

`wanted` is what to scale the pool to: KEDA's metrics-api scaler reads it
with `valueLocation: wanted`, as from a `ScaledObject` like this one:

```yaml
triggers:
  - type: metrics-api
    metadata:
      url: https://app.fctl.sh/api/v1/runner/enroll/demand
      valueLocation: wanted
      targetValue: "1"
      authMode: bearer
    authenticationRef:
      name: fctl-enrollment-token   # a TriggerAuthentication whose token is the fctl_et_…
```

`PATCH /api/v1/workspaces/{id}/enrollment-tokens/{token}` with `{"name":
…, "labels": […], "placement": "spread"|"packed", "max_runners": n}` (0 for
no limit) changes a pool; its runners carry the new labels and placement
at once. A self-hosted control plane whose deployment sets
`FCTL_METRICS_TOKEN` also serves every workspace's pools to Prometheus at
`GET /api/v1/metrics`, with that token as the bearer token
([Self-hosting](self-hosting.md#runner-pools-in-prometheus)).

## Slack

fctl's Slack app ([Start agents from Slack](slack.md),
[Architecture](architecture.md#slack)): what a workspace lets people and
agents do in the Slack workspaces it works in, your Slack accounts, and
the instance's app. The types are in
[`crates/fctl-proto/src/slack.rs`](../crates/fctl-proto/src/slack.rs).

| Request | What it does |
|---|---|
| `GET /api/v1/workspaces/{id}/slack` | `WorkspaceSlack`: whether the instance has a Slack app (`configured`) and Slack's events reach it (`events`, `socket_mode`, `socket_connected`), whether it lets workspaces know people by address (`match_email`), and its `connections`: each Slack workspace (`team`, `name`, `domain`, `status`: `active` or `revoked`), its `settings`, its `channels` (`project`, `readable`, `private`), what each project does with it (`projects`), what agents read there in a sentence (`reach`) and how many members linked their account (`linked`) |
| `POST /api/v1/workspaces/{id}/slack/connect` | `{"url", "expires_at"}`: the link, for ten minutes, that installs fctl's app in a Slack workspace and connects it, opened in the admin's browser (admins) |
| `PATCH /api/v1/workspaces/{id}/slack/{team}` | `{"channels", "direct_messages", "search", "agent_replies", "notifications", "project_events", "match_email", "transcripts": "keep" \| "drop", "instructions"}`: what it lets people and agents do there; what it leaves out stays (admins; `match_email` where the instance allows it). `instructions` is how agents write what they post there, at most 4,000 characters: `null` for fctl's guidance (`DEFAULT_SLACK_INSTRUCTIONS`), `""` for none |
| `DELETE /api/v1/workspaces/{id}/slack/{team}` | stops working there, with its channels; once no workspace works in the Slack workspace, fctl's app uninstalls itself (admins) |
| `GET /api/v1/workspaces/{id}/slack/{team}/channels` | its public channels, not shared with other organizations, at most 200 (`?query=` narrows them; `more` says there are others) (admins) |
| `PUT /api/v1/workspaces/{id}/slack/{team}/channels/{channel}` | `{"name", "project", "readable"}`: the project (id or slug, `""` for none) its mentions start sessions in, and whether agents read it (public channels only); what it leaves out stays, and a channel with neither goes from the list. fctl's app joins a public channel (admins) |
| `GET /api/v1/me/slack` | `MySlack`: your Slack `accounts` (`via`: `linked` or `email`, and the `dm_project` your messages with fctl start sessions in) and the Slack workspaces your workspaces work in (`teams`) |
| `POST /api/v1/me/slack/link` | `{"url", "expires_at"}`: the link that links your Slack account, for a browser where you're signed in (`?team=` a Slack workspace's id) |
| `PATCH /api/v1/me/slack/{team}` | `{"dm_project": "web"}`: the project your messages with fctl start sessions in there (`""`: choose each time) |
| `DELETE /api/v1/me/slack/{team}` | unlinks your account there |
| `GET /api/v1/admin/slack` | `AdminSlack`, for instance admins: which variables are set, Socket Mode's state (`socket_connected`, `socket_since`, `socket_error`), whether Slack can reach the instance (`reachable`), the `manifest` that creates the app (also `manifest_yaml`, and `create_url`, which opens Slack's form with it), the addresses Slack calls, and the Slack workspaces it's installed in |

`PATCH /api/v1/admin/settings` with `{"slack_match_email": true}` lets
workspaces know people by their verified address in Slack, and `PATCH
/api/v1/me/notifications` with `{"slack": true}` is "Tell me in Slack":
`GET /api/v1/me/notifications` says where they go (`slack`, each Slack
workspace with your account there and whether its workspaces let
notifications go there). A session that started in Slack names its thread
(`slack`: `team`, `channel`, `channel_name`, `place`: `channel`,
`private` or `dm`, `thread_ts`, `url`), and its transcript's messages
from Slack say so (`slack` in a `user_message`: who wrote it, where, its
link, and with `dropped` once its workspace dropped what it said).
`GET /api/v1/instance` says whether the instance has a Slack app
(`features.slack`) and takes Slack's events (`features.slack_events`).

Slack calls the rest, signed with the app's signing secret:
`POST /api/v1/slack/events` (the Events API), `/interactivity` (buttons,
forms and shortcuts) and `/commands` (`/fctl`); and people's browsers come
back to `GET /api/v1/slack/installed` and `/linked` from signing in to
Slack.

## Routes

The routes are listed in
[`crates/fctl-control/src/lib.rs`](../crates/fctl-control/src/lib.rs), and
[`crates/fctl-client/src/api.rs`](../crates/fctl-client/src/api.rs), the
CLI's client, calls each with its types.

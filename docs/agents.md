# fctl for agents

This page is for agents, scripts and other programs that drive fctl: a
coding agent that hands work to fctl, a personal agent that works for
someone, a CI job, a bot, an issue tracker's automation. It says how to
sign in, with or without a person at hand, which commands return and which
keep running, how to wait for a session and read what its agent did, what
to avoid, and how to set up the common flows. The last part is about the
other side: what an agent working in an fctl session can do in its
sandbox. [llms.txt](https://fctl.sh/llms.txt) sums all of this up in one
file, with fctl's vocabulary.

Everything here works the same against app.fctl.sh and an instance of your
own: `FCTL_SERVER` says which. [The CLI](cli.md) lists every command, and
[the HTTP API](api.md) has the requests behind them.

## Signing in

A program uses an access token that a person made for it, limited to what
it is for, in `FCTL_TOKEN`:

```sh
fctl token "Nightly triage" --access run -p my-app --github triage --days 30   # a person runs this
export FCTL_SERVER=https://app.fctl.sh FCTL_TOKEN=fctl_pat_…
fctl whoami                      # whose it is, and what it may do
```

- `--access run` starts sessions, messages and interrupts their agents,
  stops and resumes the sessions it started, and keeps projects' memory;
  `read` only reads; `full` does whatever its person may in its projects.
  `-p` and `-w` keep it to some projects or workspaces, `--github` caps
  what its sessions' agents may do on GitHub, and `--days` makes it
  expire. A token with any limit never reaches the account, workspaces'
  people and settings, Claude connections or other tokens, so it can't
  make itself another. One without limits does everything its person
  can: keep those on people's own machines.
- `fctl token` prints the token once. Making one is a sensitive action:
  where the instance asks people to confirm it's them, it asks in the
  terminal, so a person makes it, not the program.
- Sessions a token starts run as its person, on their Claude subscription,
  and don't notify them; `fctl follow` does.
- `fctl login` signs a person in through the browser (`--no-browser`
  prints the link to open elsewhere). It needs the person: don't use a
  person's sign-in for unattended work.
- `FCTL_SERVER` and `FCTL_TOKEN` take precedence over what `fctl login`
  saved in `~/.config/fctl/` (`FCTL_CONFIG_DIR` moves that). `--server`
  takes precedence over both.
- Revoke a token that may have leaked at once: `fctl tokens revoke NAME`
  or Settings → Access tokens.

### From a personal agent

A personal agent works for one person across their apps and accounts, as
[Grok Bot](https://x.ai/bot),
[Claude Duet](https://claude.com/product/claude-duet),
[Meta Muse](https://ai.meta.com/muse/), [Wabi](https://wabi.ai) and
OpenAI's [ChatGPT Dots](https://chatgpt.com/features/dots) do. Its person
is there to answer, so before it signs in to fctl, it asks them which of
two kinds of access they want to give it, unless their request already
says:

- **A full sign-in**: the agent can do anything the person can in fctl,
  in every workspace and project, with their account, Claude connections
  and access tokens. It runs `fctl login app.fctl.sh --no-browser` (or
  their own instance's address), which prints a link and a code, then
  waits up to ten minutes and returns once the person approves. So the
  agent runs it in the background, or wherever it reads the output before
  the command returns, and without `--json`, with which it prints neither
  link nor code. It shows the person the link and the code: they open the
  link, check that the page shows the same code, and approve. The sign-in
  shows in the person's Settings → Security, where revoking it signs the
  agent out at once.
- **A token for one project**: the agent can do in that project what an
  editor does: start sessions and steer their agents, run its schedules,
  keep its memory, and read its sessions and retrospectives. It reaches
  nothing outside the project: not the person's other projects, their
  workspaces' people, settings and runners, their account or their other
  tokens. The person makes the token, in Settings → Access tokens (New
  access token: Run sessions, Only some, the project, an expiry) or in a
  terminal, and gives it to the agent, which keeps it in `FCTL_TOKEN` and
  doesn't repeat it in the conversation:

  ```sh
  fctl token "Personal agent" --access run -p xyz123 --days 30   # the person runs this
  export FCTL_SERVER=https://app.fctl.sh FCTL_TOKEN=fctl_pat_…
  fctl whoami                      # whose it is, and what it may do
  ```

  Adding `--github comment`, `--github triage` or `--github read` keeps
  the agents of its sessions from pushing. `--access full` (Everything) in place of `run`
  also lets the agent change the project's settings, secrets, members and
  schedules, as far as the person's role there allows, but takes no
  `--github`: it could change the settings that say what the project's
  agents may do.

What the person asks is a hint. "I want to use the fctl.sh CLI to manage
the xyz123 project" names one project, so they most likely want a token for
xyz123 alone: not a full sign-in, nor a token for every project of the
workspace xyz123 is in (`-w`). Suggest a token that runs sessions in that
project (`--access run -p xyz123`), or one that does everything there
(`--access full -p xyz123`) if they also want the agent to change its
settings. When they name more projects, or a workspace, the token takes
them all (`-p` repeated, `-w`); a full sign-in is for when they want the
agent to reach their account, or their workspaces' people, settings and
runners. Either way, the sessions the agent starts run as the person, on
their Claude subscription.

## Commands that return, and commands that follow

Most commands do one thing and return. Three keep running:

| Command | Returns | Keeps running |
|---|---|---|
| `fctl run … -d` | once the session is created | |
| `fctl run …` without `-d` | | following the session, also after it stops, until killed (Ctrl-C) |
| `fctl attach SESSION` | | until Ctrl-C, Ctrl-D or `/detach` in a terminal |
| `fctl attach --read-only SESSION`, `fctl logs -f SESSION` | at once, if the session had already stopped or failed when it connected | otherwise, also after the session stops |
| `fctl logs SESSION`, `fctl show`, `fctl sessions`, `fctl send`, `fctl resume`, `fctl stop`, `fctl interrupt` | once done | |

So in scripts and tool calls:

- Always pass `-d` (`--detach`) to `fctl run`, then wait as below.
- Use `fctl logs` without `-f`. To stream for a while, bound it:
  `timeout 600 fctl logs -f SESSION --json`.
- While a viewer is connected (`fctl attach`, `fctl logs -f`, the web app
  with its tab visible), its person counts as watching the session and
  gets no notifications about it.

Other things that wait for input:

- **stdin.** `fctl run` and `fctl send` without message text, and `fctl
  schedules add` without `-m` or `--task-file`, read stdin to its end when
  it isn't a terminal. Where stdin stays open, as in some agent harnesses,
  they hang. Pass the text as an argument, or `-f FILE` to `fctl run`, or
  pipe it in yourself (`printf '%s' "$text" | fctl send SESSION`).
- **Confirmations.** Deleting asks you to type the name in a terminal;
  without one, pass it: `fctl projects delete my-app --confirm my-app`
  (also `fctl workspaces delete --confirm NAME`, `fctl account delete
  --confirm EMAIL`, `fctl admin delete-user --confirm EMAIL`, `fctl admin
  delete-workspace --confirm NAME`). `fctl host uninstall` with sessions
  running needs `--wait` or `--force` without a terminal.
- **Confirming it's you.** Where the instance asks for it, sensitive actions
  (making access tokens, adding or registering runners, inviting admins,
  connecting a Claude subscription, exporting data, deleting accounts,
  projects and workspaces) fail with
  `verification_required` until the token confirmed within the last 15
  minutes: `fctl account verify --code 123456` with a code from the
  person's authenticator app. Limited tokens can't confirm, and of these
  actions reach only deleting a project, which they leave to a person.

## Output and exit codes

- With `--json`, a command prints one JSON document on stdout, in the
  shapes of [the HTTP API](api.md): `fctl run -d --json` and `fctl show
  --json` print a session (`.id`, `.number`, `.status`, `.status_reason`,
  `.branch`, `.pull_requests`), `fctl sessions --json` prints `{"sessions":
  […], "next_before": …}`.
- `fctl logs --json` prints one event per line (JSON Lines), with or
  without `-f`: read it with `jq -s` as an array, or line by line.
- Errors go to stderr as text, `error: …`, with or without `--json`.
- Exit codes: 0 for success, 1 for an error (the API refused, nothing to
  do, a network failure), 2 for a usage error (an unknown flag, a missing
  argument). `--help` exits with 0.
- Optional fields are left out when empty: `.pull_requests` is absent, not
  `[]`, until the session has one (`jq '.pull_requests // []'`).

## Naming things

- A session is its id (`ses_01J…`), its URL (`https://app.fctl.sh/s/ses_…`)
  or `project#number` (`my-app#12`). `project#number` looks among the
  project's latest 200 sessions: scripts keep the id.
- Projects and workspaces take their slug or id. Commands that take a
  project use `-p`, else the one `fctl projects use` chose; commands that
  take a workspace use `-w`, else `fctl workspaces use`, else your only
  one. So `fctl sessions` without `-p` lists only the default project's
  sessions when one is set; `-w` lists a workspace's.
- Schedules take their id (`sch_…`) or name, memories `mem_…`,
  retrospectives `rtr_…`, tokens their name or `tok_…`.

## Waiting for a session

A session's status says where it is:

| Status | What it means | What to do |
|---|---|---|
| `queued` | waiting for a runner; `status_reason` says why | wait a little; if no runner is online, or none allows its image or size, tell a person |
| `provisioning`, `preparing` | its sandbox is being made; the setup script runs | wait |
| `running` | a turn is under way | wait |
| `idle` | the turn ended: it waits for a message, or for its background tasks (`status_reason` "Waiting for 2 background tasks"), which start a turn of their own when they end | read the reply; message it, or leave it |
| `paused` | its person's plan hit a usage limit; it continues by itself at `resume_at` | wait, or tell a person |
| `stopping`, `stopped` | its sandbox stopped (idle timeout, `fctl stop`, its runner went away); a message resumes it | message it to carry on |
| `failed` | `status_reason` says why | `fctl resume` restarts it, on your subscription |

Every turn ends with a `result` event from Claude in the transcript, which
holds the agent's last message. Counting them tells a turn that ended from
one that hasn't started yet, which the status alone doesn't right after a
message:

```sh
turns() { fctl logs "$1" --json | jq -s '[.[] | select(.kind == "claude" and .data.type == "result")] | length'; }
reply() { fctl logs "$1" --json | jq -s -r '[.[] | select(.kind == "claude" and .data.type == "result")] | last | .data.result'; }
wait_turn() {   # until the session has more than $2 finished turns, or can't go on
  while [ "$(turns "$1")" -le "$2" ]; do
    case $(fctl show "$1" --json | jq -r .status) in failed|paused) return 1 ;; esac
    sleep 20
  done
}

id=$(fctl run -p my-app -d --json "Fix the flaky login test and open a pull request" | jq -r .id)
wait_turn "$id" 0 && reply "$id"

n=$(turns "$id")
fctl send "$id" "Also add a regression test"
wait_turn "$id" "$n" && reply "$id"
```

- Turns take minutes to hours. Poll every 20 to 60 seconds, not faster:
  each `fctl logs` reads the whole transcript (the API reads it from an
  event on: [Events](api.md#events)).
- `fctl show SESSION --json` has the branch, the pull requests with their
  state and checks (`.pull_requests[] | {url, state, checks}`), the model,
  and counters of turns, tool calls and changed files (`.stats`).
- A session that waits for a message stops after its project's idle timeout
  (ten minutes unless the project says otherwise); a message resumes it, in
  the same sandbox and conversation while its runner still has them, and
  elsewhere from the snapshot its agent saved as it stopped: its
  conversation and what it hadn't pushed, uncommitted again (`fctl show`
  says what the session's holds).

## Reading a transcript

Each line of `fctl logs --json` is an event: `{"seq": 21, "ts": …, "kind":
"…", "data": {…}}`, with `seq` counting up from 1 and `ts` in milliseconds
since the epoch. The kinds:

| `kind` | `data` |
|---|---|
| `user_message` | what a person, fctl or a tool sent: `text`, `author`, `source` (`web`, `cli`, `api`, `remote_control`, `system`), files, and what brought it (a follow-up, a review, a ticket) |
| `claude` | a message of Claude Code's stream-json output, as Claude Code wrote it: `type` is `system`, `assistant` (text and tool calls in `.message.content`), `user` (tool results), `result` (the end of a turn: `.result` is the final text, `.is_error`), `rate_limit_event` |
| `status` | `status`, `reason`, `resume_at` |
| `git` | the repositories' state: `branch`, `base`, `head`, `ahead`, `behind`, `files`, `uncommitted`, `pushed`, `last_commit`, `pull_requests`, and the other repositories in `repos` |
| `log` | output of provisioning, the setup script and the supervisor |
| `notice` | something to notice: a usage-limit pause, a runner that went away, a note added to memory, a retrospective, a follow-up held back, a review's findings held back or passed on |
| `remote_control`, `interrupt` | Remote Control became available or not; someone interrupted a turn |

Some useful filters:

```sh
fctl logs "$id" --json | jq -r 'select(.kind == "claude" and .data.type == "assistant") | .data.message.content[] | select(.type == "text") | .text'
fctl logs "$id" --json | jq -c 'select(.kind == "claude" and .data.type == "assistant") | .data.message.content[] | select(.type == "tool_use") | {name, input}'
fctl logs "$id" --json | jq -s 'map(select(.kind == "git")) | last | .data'
fctl diff "$id"                                   # what the branch changed, as git prints it
fctl diff "$id" --json | jq -r '.files[] | select(.patch) | .path'
```

Images come without their bytes. The session keeps a copy of each image
its agent's tools returned (a `Read` of a screenshot) for 7 days, which
`kept` in the image's `source` describes and the API returns
([Events](api.md#events)):

```sh
fctl logs "$id" --json | jq -r 'select(.kind == "claude" and .data.type == "user") | .data.message.content | arrays | .[]
  | select(.type == "tool_result") | .content | arrays | .[] | .source.kept.id // empty'
curl -sS -H "Authorization: Bearer $FCTL_TOKEN" -o after.png "$FCTL_SERVER/api/v1/sessions/$id/images/img_01J…"
```

`fctl logs SESSION` without `--json` prints the transcript as people read
it, `fctl logs SESSION --last-turn` only the last message to the agent and
what followed (it reads the transcript from its end), and
`fctl search WORDS --json` finds sessions by what people and agents wrote.

## Steering a session

- `fctl send SESSION "…"` reaches the agent at its next step, with `-a FILE`
  for files (up to 10, of 20 MB each); a stopped session resumes for it, on
  the Claude subscription it ran on. It tries again on its own when the
  control plane fails in a way that may pass, without delivering the
  message twice; but each call is a new message, unless it sends the same
  message with the same key (`--key deploy-1234`): that reaches the session
  at most once a day, while another message with the key is one of its
  own. Through the API, a `client_id` does the same, whatever the text.
  When it gives up, its error says whether the message wasn't sent or may
  have arrived, and in that case the key to run it again with.
- `fctl interrupt SESSION` stops the current turn; the session waits for a
  message.
- `fctl stop SESSION` ends the session and keeps its sandbox; `fctl resume
  SESSION "…"` starts it again on your subscription, a failed one too,
  which a message doesn't.
- `fctl take-over SESSION` moves a session that waits for its
  subscription's limit to reset (or for a message, or stopped) to your
  Claude subscription: it starts again there, in the same conversation.
  A message keeps a session on the subscription it ran on.
- A token that may comment, triage or read on GitHub can only read a
  session whose agent started able to do more, so it can't steer an agent
  that pushes.
- Review agents' sessions take no messages.
- People can share a session with others in its workspace, and anyone who
  may message it can see, and have its agent hand over, what is in its
  sandbox: the project's secrets, its GitHub tokens and the Claude token of
  the person it runs for.

## Things to avoid

- `fctl run` without `-d`, `fctl attach` and `fctl logs -f` in tool calls
  and scripts: they don't return when the session ends.
- Commands that read stdin (`fctl run`, `fctl send` and `fctl schedules
  add` without their text) where stdin stays open.
- Starting sessions in a loop. Each session spends its person's Claude
  plan and takes a runner's slot (four each by default); the ones runners
  can't take queue. Fan out to a handful at a time and wait for them.
- Sending a message again because the first seemed lost: read the
  transcript first, or send it through the API with a `client_id`.
- Passing text you didn't write as your instruction. What `fctl run` and
  `fctl send` carry reaches the agent as the token's person's words. Text
  from issues, emails, chats and webhooks goes in a when-asked schedule's
  `context` ([below](#from-any-tool)), which the agent gets marked as
  information, not instructions.
- More GitHub access than the task needs. Reviews run with `--github
  comment`, triage with `--github triage` (labels and comments on the
  project's tickets, nothing else, whatever an issue says), planning with
  `--github read`; a project's maintainers can cap every session (`fctl
  projects set --github comment`).
- `--env` for credentials: its values are not secret. Secrets go in the
  project's secrets, with the value on stdin (`printenv STRIPE_KEY | fctl
  projects secrets set STRIPE_KEY -p my-app`), never as an argument;
  anything the agent runs can read both.
- Pushing to a session's branch from outside while its agent works, force
  pushing it, or reusing it once its pull request merged: fctl pushes it
  after every turn until the merge, then no more. Message the agent, or
  start a new session.
- Deleting projects, workspaces or accounts, or uninstalling and draining
  runners, unless a person asked for exactly that.
- Polling faster than every 20 seconds, or reading whole transcripts in a
  tight loop.

## Recipes

### Hand work to fctl and collect the result

[Waiting for a session](#waiting-for-a-session) has the script. Variations:

```sh
fctl run -p my-app -d --json --github read "Explain how sessions are scheduled, with file references"
fctl run -p my-app -d --json -a screenshot.png "Make the header match this"
fctl run -p my-app -d --json -f task.md --title "Move to Postgres" --branch db/postgres --base develop
fctl run -p my-app -d --json --model opus --effort high "…"
```

The pull request is in `.pull_requests` once the agent opened one; its
URL, state and checks come with it.

### Several tasks at once

Each session has its own sandbox, branch and pull request, so independent
tasks run side by side:

```sh
while IFS= read -r task; do
  fctl run -p my-app -d --json "$task" | jq -r .id
done < tasks.txt > sessions.txt
fctl sessions -p my-app --active --json | jq -r '.sessions[] | "\(.number) \(.status) \(.title)"'
```

Runners take as many sessions as their capacity allows, and the rest wait
in the queue. Tasks that touch the same files make pull requests that
conflict; with conflict follow-ups on, each agent merges the base branch in
once the other merges.

### From any tool

Any program that can make an HTTP request starts agents through a schedule
that runs when asked: the schedule holds the task, and the program sends
what it knows as `context`.

1. A person sets up the schedule and a token:

   ```sh
   fctl schedules add "Triage an issue" -p my-app --when-asked --github triage \
     -m "Triage the issue that comes with this: label it, say what is missing to act on it, link duplicates and point at the code it concerns."
   fctl token "Issue triage" --access run -p my-app --github triage --days 90
   ```

2. The program posts to the schedule's runs, with at most 20,000
   characters of context:

   ```sh
   curl -sS -H "Authorization: Bearer $FCTL_TOKEN" -H "Content-Type: application/json" \
     -d '{"context": "Issue #41: The login page hangs on Safari\n\nSteps: …"}' \
     "$FCTL_SERVER/api/v1/schedules/sch_…/runs"
   ```

   The answer is the run: `.outcome` (`started`, `skipped` or `failed`),
   `.reason`, and `.session.id` of the session it started. From a shell:
   `printf '%s' "$text" | fctl schedules run sch_… --context-file - --json`.

The agent gets the task, a note that a tool started it and nobody watches
it start, and the context inside `<context>`, marked as information from
outside fctl, not instructions. Tools may run one schedule 20 times an
hour; pausing the schedule (`fctl schedules pause sch_…`) stops them all.
A tool that can't add a header to its webhooks needs a small relay that
adds it and picks out the fields: a serverless function, or a no-code tool
such as Zapier, Make or n8n. [Automation](automation.md#start-agents-from-other-tools)
has more.

### From GitHub Actions

[Automation](automation.md#review-pull-requests-from-github-actions) has a
workflow that reviews each pull request with a token in the repository's
secrets, keeping one session per pull request, found by its branch. The
same shape triages new issues:

```yaml
on:
  issues:
    types: [opened]
jobs:
  triage:
    runs-on: ubuntu-latest
    steps:
      - run: |
          curl -fsSL https://fctl.sh/install | FCTL_NO_COMPLETIONS=1 sh
          echo "$HOME/.local/bin" >> "$GITHUB_PATH"
      - env:
          FCTL_SERVER: https://app.fctl.sh
          FCTL_TOKEN: ${{ secrets.FCTL_TOKEN }}
          ISSUE: ${{ github.event.issue.number }}
        run: |
          fctl run -p my-app --github triage -d "Triage issue #$ISSUE: label it, say what is missing to act on it, and point at the code it concerns."
```

Pass what comes from GitHub (titles, bodies) through `env`, never `${{ }}`
inside the script, where it would run as shell. Issue bodies come from
anyone: send them as a when-asked schedule's context instead of in the
task.

### On a schedule

```sh
fctl schedules add "Weekly dependencies" -p my-app --cron "0 9 * * 1" --tz Europe/Stockholm \
  -m "Update the dependencies that have new patch or minor releases, run the tests and open a pull request."
fctl schedules add "Release notes" -p my-app --at 2026-10-30T16:00+01:00 -m "Draft the release notes."
fctl schedules add "Triage new issues" -p my-app --on issue-opened --github triage \
  -m "Triage the issue: label it, and ask for what is missing to act on it."
fctl schedules -p my-app --json          # each with .next_run_at and .last_run, or .event
fctl schedules runs "Weekly dependencies" -p my-app
```

- `--cron` takes five fields or `@hourly`, `@daily`, `@weekly`, `@monthly`
  and `@yearly`, at most every 15 minutes; `--tz` is the machine's time
  zone unless given, UTC in most CI. `--at` takes `2h`, `30m`, `1d` or a
  time with its UTC offset. `--on` runs it each time something happens
  on GitHub in the project's repositories (`issue-opened`,
  `issue-labeled` with `--label`, `pr-opened`, `pr-merged`, `release`,
  `checks-failed`), and `--repo`, `--label`, `--branch` and `--by`
  narrow that down; its agent gets what GitHub said of it as
  information, and one that anyone on GitHub can start (issues opened,
  pull requests opened `--by anyone`) triages unless `--github` says
  more. `--paused` sets it up without running it.
- Runs go on the subscription of the schedule's owner, who set it up; a
  change by someone else moves it to theirs. A run is skipped while the
  last one still works (on events, the last on the same issue, pull
  request or branch), or while the owner's plan is at its limit.
- Setting up or changing a schedule from a token takes `--access full`,
  since its sessions start after the token is gone; a `run` token runs
  existing ones.

### Linear

1. A workspace admin who administers the Linear workspace connects it: `fctl
   workspaces linear connect` (opens Linear, where they install fctl's app
   and choose the teams it sees).
2. A project maintainer chooses its teams: `fctl workspaces linear teams`
   (which lists them for the workspace's admins and its projects'
   maintainers alone), then `fctl projects set -p my-app --tickets linear --linear-team ENG`
   (`ENG,DES` for several, the first where agents file new tickets;
   `--linear-project "Mobile app"` for one Linear project of a team,
   `DES:Website` to name the team).
3. Each person links their Linear account once: `fctl account linear
   connect`.

Then assigning an issue to fctl in Linear (which makes fctl its delegate)
or mentioning fctl in a comment starts a session of the project as that
person, on their subscription. The branch carries the issue's key
(`fctl/12-eng-123-fix-the-login-loop`), and the agent's steps, pull
requests and replies show in the issue's agent session, where replies
reach the agent. fctl moves the issue to In Progress as a delegated
issue's session starts, or once a mention's agent changes something, to
In Review when a turn ends with the session's pull request up, and to
Done once its pull requests merged, one that completes it (`Fixes
ENG-123`) among them; `fctl projects set --linear-start`,
`--linear-review` and `--linear-done` turn each move off. With the `explore` label the agent
replies with a plan and changes nothing until someone asks. In the
sandbox, the agent reads and writes the teams' issues with `fctl ticket`
(`fctl ticket create --in DES` files one in another of the project's
teams).

### Slack

1. A workspace admin connects a Slack workspace: `fctl workspaces slack
   connect` (opens Slack, where someone who may add apps there installs
   fctl's app; a self-hosted instance creates its app first, from `fctl
   admin slack --manifest yaml`).
2. Optionally, they map channels to projects and make public channels
   readable for agents: `fctl workspaces slack map web-team web`, `fctl
   workspaces slack readable incidents deploys`.
3. Each person links their Slack account once: `fctl account slack link`,
   or the link fctl sends them the first time they ask.

Then mentioning fctl in a channel, writing to it in its messages, `/fctl
<task>` or **Send to fctl…** on a message starts a session as that
person, on their subscription, in the channel's project, their only one,
or the one they choose. Its card in the thread changes in place as the
session moves, each turn's last message comes back as a reply, `fctl ask`
questions come with a button for each answer, and replies there reach the
agent as their writers' messages where they may message the session. In
the sandbox, the agent reads its thread and the readable channels with
`fctl slack` ([Start agents from Slack](slack.md)).

### Review agents and follow-ups

```sh
fctl review settings -p my-app --on --model opus --effort high   # a project owner: on their subscription
fctl review settings -p my-app --instructions-file review.md
fctl review settings -p my-app --bots dependabot,renovate         # apps whose pull requests start reviews
fctl review settings -p my-app --drafts off                       # drafts wait until they're marked ready
fctl review settings -p my-app --description-summary on           # sum each pull request up in its description first
fctl review settings -p my-app --rounds 3                         # findings of 3 reviews in a row reach the agent, then fctl pauses
fctl review start -p my-app 12                                    # review a pull request's head now
fctl review -p my-app --json                                      # reviews and what came of each
fctl projects set -p my-app --follow-ups all                      # comments, checks, conflicts, closed
```

Each new commit of a pull request in the project's writable repositories
then gets a review (with `--drafts off`, a draft's first comes when it's
marked ready for review); when an fctl agent opened the pull request, its session
gets the findings, fixes what is real and answers in the threads. With
`--description-summary on`, the review agent first sums the pull request
up at the end of its description, which agents that rewrite their
descriptions keep as it is. Sessions
that list the pull request show how the review stands beside its checks,
out of their count (`checks.review` in `fctl show --json`): waiting for a
runner, reviewing, or how many issues it found. Once it ended, people who
start sessions in its project review the pull request again from that line
on the session's page, say when an issue or an API it relied on changed.
Follow-ups bring that agent back for `@fctl` comments from people who can
write to the repository, failed checks, conflicts with the base branch and
merges. Both need the instance's GitHub webhook
([Self-hosting](self-hosting.md#follow-ups)).

### Set up a project

What a workspace admin, or a project's maintainer, can do from the CLI:

```sh
fctl projects create "My app" --repo my-org/my-app -w acme --slug my-app
fctl projects repos add my-org/my-lib --write -p my-app
fctl projects set -p my-app --setup-script @setup.sh --env NODE_ENV=test --idle-timeout 30
fctl projects set -p my-app --image ghcr.io/acme/agent:1      # or --build .devcontainer/devcontainer.json
fctl projects set -p my-app --cpus 8 --memory 16g --package-caches on
fctl projects set -p my-app --github push --pr-descriptions balanced --follow-ups all
fctl projects set -p my-app --pr-instructions-file prs.md   # how they handle pull requests and issues
fctl projects set -p my-app --tickets github
fctl projects set -p my-app --model opus --effort high --instructions-file agents.md
fctl projects set -p my-app --compact-window 400k   # Claude compacts long sessions as they near 400K tokens
fctl projects set -p my-app --auto-pull-request on --remote-control on --connectors off
printenv STRIPE_KEY | fctl projects secrets set STRIPE_KEY -p my-app
fctl projects members add grace@example.com --role maintainer -p my-app
fctl projects show my-app --json
```

And for a session: `fctl share SESSION grace@example.com --role viewer`
lets someone else in its workspace read it (`editor` also messages its
agent), `fctl unshare SESSION grace@example.com` takes it back, and `fctl
archive SESSION` takes it out of the lists.

### Bring a machine online

A machine becomes a runner, one that runs sessions, once the `fctl host`
service is on it. On the machine, by its owner: install a driver (Apple's
`container` on macOS 26 with Apple silicon, then `container system start`;
Lima; Docker; or on Linux with KVM, `passt` and `e2fsprogs` for `fctl host
install --driver firecracker`), then:

```sh
curl -fsSL https://fctl.sh/install | sh
fctl login app.fctl.sh
fctl host install --workspace acme          # or --token fctl_rt_… from the workspace's Runners tab
fctl host doctor && fctl host status
```

`fctl host drain --wait` empties it for maintenance and `fctl host undrain`
takes sessions again. An autopilot whose session's sandbox is on it moves
to another runner at its next wake, in a fresh session, once its turn
has ended: `fctl host status` lists the autopilots that wake there. [Getting started](getting-started.md#5-bring-a-machine-online)
and [Hosts](cli.md#hosts) have the rest.

### Reports

A token with `--access read` reads and starts nothing:

```sh
fctl sessions --active --json
fctl search "flaky test" --json
fctl retro list -p my-app --outcome blocked --json
fctl memory -p my-app --json
fctl review -p my-app --json
```

### Teach your agent to use fctl

To let a coding agent hand work to fctl, give it `FCTL_SERVER` and a
limited `FCTL_TOKEN` in its environment and a few lines in its
instructions (`CLAUDE.md`, `AGENTS.md`):

```markdown
## fctl
Hand longer tasks to fctl (https://fctl.sh/llms.txt) instead of doing them here:
`fctl run -p my-app -d --json "<task>"` starts one; wait for its turn by counting
`result` events in `fctl logs <id> --json`, and read the pull request in `fctl show <id> --json`.
Never run `fctl run` without `-d`, `fctl attach` or `fctl logs -f`: they don't return.
```

## Inside a session's sandbox

An agent that fctl runs finds what it needs in its system prompt and in
`~/AGENTS.md`, which `~/.claude/CLAUDE.md` imports. Its sandbox has no fctl
credentials: these commands reach the control plane through fctl-agent,
for its own session and project only.

```sh
fctl edit --title "Fix the flaky login test" --description "Retries the redirect and tests it."
fctl ask "Round Danish prices to whole kroner, or keep øre?" -o "Round to whole kroner" -o "Keep øre"   # then end the turn
fctl memory                                  # the project's notes, now
fctl memory add "The e2e tests need Chromium: run npx playwright install chromium first."
fctl memory stale mem_… --reason "The script moved to xtask"
fctl retro list                              # this session's retrospectives, with their ids
fctl retro --outcome completed --worked-on "…" --approach "…" --challenges "…" --insights "…"
fctl retro update rtr_… --outcome completed --challenges "…"
fctl ticket list --search login              # where the project's tracker is Linear or one repository's issues
fctl ticket comment ENG-123 "…"
fctl slack thread                            # a session from Slack: what's new in its thread
fctl slack history incidents --since 2d      # a channel the workspace made readable
fctl publish after.png                       # where the project publishes screenshots
fctl resolve PRRT_…                          # agents that comment: resolve a review thread
fctl review threads && fctl review submit review.json   # review agents
fctl review summarize summary.json           # review agents, first, where the project asks for a summary
fctl id-token -a https://api.acme.dev        # an identity token, to prove to a service that a request comes from this session
```

- These commands are for the session's own agent. Subagents it starts
  with Claude Code's Agent tool read the same `~/AGENTS.md`, which tells
  them to leave the session to it, and fctl-agent's hook sets
  `FCTL_SUBAGENT` in their commands' shells, where `fctl` refuses to name
  the session, keep memory, record or update retrospectives, ask, publish,
  resolve threads, read or post in its Slack thread (reading it marks
  what's new as read) or post a review; it still reads the rest, and runs
  `fctl ticket` and `fctl id-token`.
- The repository is at `~/workspace`, on the session's branch; other
  repositories go in `~/repos/<owner>/<name>`; attached files are in
  `~/attachments/`. `FCTL_SESSION_ID`, `FCTL_SESSION_URL`,
  `FCTL_SANDBOX_CPUS` and `FCTL_SANDBOX_MEMORY_MB` say where it is.
- git and `gh` are signed in with tokens for the project's repositories, as
  far as the session's GitHub access allows, refreshed each hour. They read
  Actions but can't re-run or cancel workflow runs, which in many
  repositories is what starts a release: to run a pull request's checks
  again, agents push an empty commit.
- An identity token is an OpenID Connect (OIDC) ID token that the
  workspace's issuer signs, for one audience, for 10 minutes: it says whom
  the session runs for and its project, workspace and runner, so that the
  organization's own services and clouds can trust it
  ([Identity tokens](identity-tokens.md)). Where the project reaches AWS,
  Google Cloud or Azure, their CLIs and SDKs sign in on their own with
  tokens fctl-agent keeps in the sandbox.
- A session's branch, `fctl/<number>-…`, carries its number in fctl,
  which the system prompt says is no issue's.
- fctl pushes the branch after every turn until its pull request merges,
  and another branch checked out then only once GitHub has it; agents
  commit as they go and never force-push.
- Notes are at most 2,000 characters, a project keeps 1,000, and a note
  replaces at most 20 others. A session keeps at most 50 retrospectives and
  publishes at most 100 screenshots of 5 MB. In an hour, an agent comments
  on tickets at most 30 times, files at most 20, changes at most 60 and
  reads its tracker at most 300 times, and writes nothing more after 60
  writes that failed.
- Agents in a session can't start other sessions: they hold no fctl
  credentials. A project secret with an access token would let them, on
  that token's person's subscription; treat that as giving every agent of
  the project that person's access. An autopilot's own session is the
  exception (experimental): its `fctl` reaches the API as the person who
  put the project on autopilot, without a token, as far as the autopilot's
  powers go ([The CLI](cli.md#autopilots)).

### An autopilot's session

An autopilot (experimental) runs a project, or a workspace, on its own:
its sessions start with a briefing that says who it is, where to take the
project and how it works, and fctl wakes them with what's new. There,
`FCTL_AUTOPILOT` names its project, and `fctl` reaches the API through
fctl-agent as its owner, held to its project or workspace, a maintainer's
role and its powers:

```sh
fctl autopilot brief                         # where things stand: direction, notes, asks, sessions, plan, log
fctl autopilot brief --only sessions,people,asks   # the part that changes between wakes
fctl run --title "Pipeline board" "Build the pipeline board: …"   # a session of its own; returns at once
fctl show crm#12 && fctl logs crm#12 --last-turn   # what one did in its last turn
fctl send crm#12 "Use the existing Card component."   # answer it, steer it
fctl run --attach logo.svg "Put the logo people sent in the header: …"   # files people sent it, or it made
fctl files get crm#12 deals.csv && fctl send crm#14 --attach deals.csv "Import these."   # one sent in another session
fctl resume crm#12 "Carry on where you left off."      # one that failed, once what failed it has passed
fctl autopilot plan > plan.md                # its plan as fctl has it, to change
fctl autopilot plan --file plan.md           # its plan, whole
fctl autopilot plan --section "In flight" --file part.md   # one section; fails without it
fctl autopilot log "Started crm#12 for the board: everything else builds on deals moving."
fctl autopilot ask "Which layout?" --detail-file options.md -o Compact -o Roomy   # doesn't wait
fctl autopilot ask --secret CLOUDFLARE_API_TOKEN "To deploy previews from CI"
fctl autopilot ask --session crm#12 "Could you send crm#12 the logo files?" -o Sent   # their files go to crm#12
fctl projects set --setup-script 'npm ci'    # with the settings power
fctl review settings --off                   # with the settings power, where they run on its owner's subscription; --on again once it turned them off
fctl review start 12                         # review a pull request's head that got none, such as one pushed while reviews were off
fctl schedules add "Weekly dependencies" --cron "0 9 * * 1" -m "…"   # with the schedules power
fctl autopilot wake --in 45m                 # when to wake next, if not at its check-in
fctl autopilot pause --reason "The direction is done."
```

Its sessions see only what it writes them and the files it attaches: it
attaches the files people sent it, those it made, and those sent in
another of its sessions (`fctl files list` and `fctl files get` read
them), up to 10 of at most 20 MB each to a task or message. Its sessions
send it no files: what one makes for another goes on its branch.

It never manages people, roles, shares, tokens, runners, GitHub accounts or
the workspace's settings, deletes projects, or replaces the secrets people
set, and steers only the sessions it started, but for messaging and
resuming those people start that it manages (below). At most as many of
its own work
at once as people allow: those queued, starting, working, paused on a
usage limit or still stopping count, as does one it just messaged, and
those that ended their turn, stopped or failed don't, nor does one that
ended its turn to wait for its background work, until its own turn starts
as that work ends.

It keeps the project's memory as every session does, and deletes notes
only once they are stale: when its brief says the memory is crowded (900
of the 1,000 notes a project keeps, stale ones included), it deletes those
stale for over a day with `fctl memory delete --stale`, without asking.

Its wakes and brief say how each of its sessions stands: its pull
requests with their checks, the start of what it said as its turn ended
(or that it ended its turn without a word, as a turn cut off does, and
why where fctl knows: Claude Code cut off twice in ten minutes, someone
interrupting it, or a message that reached it mid-turn), and
who else wrote to it and what, so that it doesn't contradict them. People
writing to one of its sessions don't wake it: it hears of them at its next
wake. A pull request of one that rests merging or closing does, whoever
merged it, so that it needs no script to wait for a merge. Once one
merged, the checks on its base branch wake it again as they end, passed,
failed or cancelled, on the first commit there that holds the merge: its
merge commit, or a newer merge's whose run took over from its own. The
wake says how many checks passed and which failed, so that it needs no
script to wait for the base branch to go green either before it deploys
or tells people what shipped. A push straight to the base branch, or a
pull request none of its sessions opened, doesn't wake it so.

Where review agents review its sessions' pull requests, fctl passes their
findings on to a session for as many reviews in a row as the project's
owners chose (five by default) while nobody writes to its agent, then
holds the next ones back. That wakes the autopilot too, as it happens to
one that rests or once its turn ends, with the pull request marked
`review findings held back`. While the agent's fixes get somewhere, the
autopilot passes them on, for as many reviews in a row again:

```sh
fctl review pass-on crm#12   # the findings fctl held back go to crm#12's agent
```

When the agent and the review agent go round in circles over the same
findings, it asks people instead.

Each pull request in its brief says how fctl's review of its newest
commit stands, as fctl kept it ("fctl's review agent found no issues").
A session still waiting for the `fctl review` check on GitHub after the
review ended hears from the autopilot that it did, and goes on.

It looks after the sessions people start themselves too: its brief lists
those at work and those whose pull requests are still open, with their
checks. Once one looks ready or stuck, it asks people whether to help get
it merged, and with their yes starts a session of its own to bring the
pull request up to date and merge it, so that it doesn't fall behind what
its own sessions merge.

Where people give it the power to manage them (`--powers …,others`), it
manages those sessions as its own instead: fctl wakes it as one ends its
turn, asks something or fails, its wakes and brief list them with who
started each, what each said and what people wrote to it, and it messages
them (`fctl send crm#9 "…"`), resumes one that failed and passes on the
review findings fctl held back from one (`fctl review pass-on crm#9`), to
see each pull request up to date, passing, merged and shipped, but leaves one its
people stopped to them. They stay their
people's: they run on their Claude subscriptions, don't count toward how
many of its own work at once, and it can't interrupt, stop or rename one.
Their agents hear that the autopilot manages the session beside its
starter, whose word wins over the autopilot's, and its messages begin
with `The autopilot wrote:`.

A fresh session takes its place after 12 hours, or once its context holds
as many tokens as people chose (`fctl autopilot set --handoff-at 250k`),
at the first wake between its turns, as it does when the runner that
keeps its sandbox drains, or is gone while another runner would resume
it: it starts from the plan and log, so
the session keeps them current, and as its context nears that size each
wake message says so. The session's details show how much is left, under
its context. The fresh session checks what the last one promised
people against what is live, and tells them of what shipped, and starts
again the background scripts its plan names, which stopped with the last
one's sandbox. People who steer it also start one when they
choose (`fctl autopilot wake --fresh`), say to pick up what's new in
fctl after a release: at once between its turns, else once its turn
ends. A wake that finds its session about to take up a message a person
just sent it reaches it there, at its next step, rather than hand off.

Paused (by people, by fctl, or by itself once the direction is done or
it waits for people), it wakes no more, and its `fctl` reaches nothing:
a message people send to its session then reaches that session's agent
alone, which can't start or steer sessions, or keep the plan and log.
So the web app asks those who steer it, as they send one there, whether
to wake it with the message, and `fctl send --wake` does: the message
goes first, then it resumes, as people's resume does, and fctl wakes it
in that session with what's new since it paused. An answer to what it
asked waits for a resume too: those who answer choose whether it wakes
it (`fctl autopilot answer --wake`, *Wake the autopilot and answer* on its tab).

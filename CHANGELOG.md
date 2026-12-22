# Changelog

What changed in each fctl release, from its Conventional Commits (`cargo xtask release` writes this file).

## 0.40.8 (2026-12-22)

### Fixes

- **control:** Show a session's model and effort before Claude starts ([#701](https://github.com/hyperstructure/fctl/pull/701))
- **web:** Keep an autopilot's resting session out of Needs you ([#704](https://github.com/hyperstructure/fctl/pull/704))
- **web:** Keep a long Needs you list inside the sidebar ([#705](https://github.com/hyperstructure/fctl/pull/705))

### Other changes

- **deps:** Bump vite from 8.3.4 to 8.4.4 ([#703](https://github.com/hyperstructure/fctl/pull/703))
- Update Rust to 1.100.1 ([#702](https://github.com/hyperstructure/fctl/pull/702))

## 0.40.7 (2026-12-10)

### Features

- Dismiss an agent's question without waking it ([#695](https://github.com/hyperstructure/fctl/pull/695))

### Fixes

- **web:** Move the caret with Home and End in text boxes on a Mac ([#694](https://github.com/hyperstructure/fctl/pull/694))
- **web:** Name the autopilot in its copy rather than calling it "it" ([#693](https://github.com/hyperstructure/fctl/pull/693))
- Let whoever turned review agents off turn them on again ([#696](https://github.com/hyperstructure/fctl/pull/696))
- Take whitespace out of pasted Claude tokens and check their shape ([#699](https://github.com/hyperstructure/fctl/pull/699))
- **host:** Let a review agent's microVM go as its run ends ([#700](https://github.com/hyperstructure/fctl/pull/700))

## 0.40.6 (2026-12-08)

### Fixes

- **host:** Give each Lambda image build its own client token ([#692](https://github.com/hyperstructure/fctl/pull/692))

## 0.40.5 (2026-12-08)

### Features

- **autopilot:** Wake the autopilot when fctl holds back review findings ([#686](https://github.com/hyperstructure/fctl/pull/686))

### Fixes

- **host:** Name Lambda microVM images by their ARN, as Lambda asks ([#687](https://github.com/hyperstructure/fctl/pull/687))
- **web:** Grant Lambda's unscoped microVM actions on any resource ([#688](https://github.com/hyperstructure/fctl/pull/688))
- **agent:** Run as the user where the kernel refuses setgroups ([#689](https://github.com/hyperstructure/fctl/pull/689))
- **agent:** Start run-as as root where no_new_privs is set ([#690](https://github.com/hyperstructure/fctl/pull/690))
- **control:** End review checks left queued when fctl lost their id ([#691](https://github.com/hyperstructure/fctl/pull/691))

## 0.40.4 (2026-12-07)

### Features

- **claude:** Name Claude connections ([#683](https://github.com/hyperstructure/fctl/pull/683))

### Fixes

- **agent:** Keep subagents from speaking for their session ([#685](https://github.com/hyperstructure/fctl/pull/685))

## 0.40.3 (2026-12-04)

### Features

- **autopilot:** Answers to a paused autopilot can wake it ([#682](https://github.com/hyperstructure/fctl/pull/682))

### Fixes

- **control:** Keep recording a session's pull requests until D1 has them ([#681](https://github.com/hyperstructure/fctl/pull/681))

## 0.40.2 (2026-12-03)

### Features

- **web:** Say when Claude refuses a session's connection, and the fix ([#675](https://github.com/hyperstructure/fctl/pull/675))
- **web:** Ask to wake a paused autopilot when you message its session ([#677](https://github.com/hyperstructure/fctl/pull/677))
- Move sessions off runners that went quiet, at once or when asked ([#678](https://github.com/hyperstructure/fctl/pull/678))

### Fixes

- **cli:** Stop fctl host doctor failing a host your own unit runs ([#676](https://github.com/hyperstructure/fctl/pull/676))
- **control:** Retry a session a full or low-disk runner declines ([#679](https://github.com/hyperstructure/fctl/pull/679))
- **web:** Stop offering to move review sessions off a quiet runner ([#680](https://github.com/hyperstructure/fctl/pull/680))

## 0.40.1 (2026-12-02)

### Features

- Start sessions a runner can't start on another runner ([#669](https://github.com/hyperstructure/fctl/pull/669))
- Take files in answers to every question an autopilot asks ([#671](https://github.com/hyperstructure/fctl/pull/671))
- **web:** Show when each line of a session's transcript came ([#672](https://github.com/hyperstructure/fctl/pull/672))
- **web:** 140 more project icons, solid drawn from outline and duotone ([#673](https://github.com/hyperstructure/fctl/pull/673))

### Fixes

- **cli:** Stop fctl host doctor looking hung while a sandbox boots ([#667](https://github.com/hyperstructure/fctl/pull/667))
- **agent:** Stop Docker's metadata guard hanging as a VM init ([#668](https://github.com/hyperstructure/fctl/pull/668))
- Mend nine bugs in sessions on AWS Lambda microVMs ([#670](https://github.com/hyperstructure/fctl/pull/670))

### Other changes

- **deps:** Bump cookie from 0.18.2 to 0.18.3 ([#666](https://github.com/hyperstructure/fctl/pull/666))
- **deps:** Bump wrangler to 4.170.0 and ws to 8.23.1 ([#674](https://github.com/hyperstructure/fctl/pull/674))

## 0.40.0 (2026-12-01)

### Features

- Run sessions in AWS Lambda microVMs ([#665](https://github.com/hyperstructure/fctl/pull/665))

## 0.39.1 (2026-12-01)

### Features

- Tell agents how to write in Slack, short by default ([#663](https://github.com/hyperstructure/fctl/pull/663))

### Fixes

- **web:** Let Slack workspace icons load ([#662](https://github.com/hyperstructure/fctl/pull/662))

## 0.39.0 (2026-12-01)

### Features

- **agent:** Let setup scripts mint identity tokens with fctl id-token ([#654](https://github.com/hyperstructure/fctl/pull/654))
- **control:** Limit how long sign-ins last, and where they come from ([#657](https://github.com/hyperstructure/fctl/pull/657))
- **control:** Let a workspace require Google sign-in of its members ([#659](https://github.com/hyperstructure/fctl/pull/659))
- **control:** Let autopilots manage the sessions people start ([#661](https://github.com/hyperstructure/fctl/pull/661))
- Start and steer agents from Slack ([#660](https://github.com/hyperstructure/fctl/pull/660))

### Other changes

- **docs:** Check that every fctl command the docs show parses ([#656](https://github.com/hyperstructure/fctl/pull/656))

## 0.38.1 (2026-11-25)

### Features

- **control:** Tell agents of earlier review findings still open ([#649](https://github.com/hyperstructure/fctl/pull/649))

## 0.38.0 (2026-11-24)

### Features

- **control:** Add runner pools with labels, placement and demand ([#634](https://github.com/hyperstructure/fctl/pull/634))
- **host:** Retire idle machines and drain within a cloud's deadline ([#635](https://github.com/hyperstructure/fctl/pull/635))
- **agent:** Resume sessions elsewhere with their conversation and work ([#636](https://github.com/hyperstructure/fctl/pull/636))
- Show admins who has Claude connected and whose token runs out ([#640](https://github.com/hyperstructure/fctl/pull/640))
- Add Terraform reference deployments for runner pools ([#639](https://github.com/hyperstructure/fctl/pull/639))
- **control:** Let domains require signing in with Google ([#642](https://github.com/hyperstructure/fctl/pull/642))
- **host:** Keep sessions' snapshots in an organization's own bucket ([#641](https://github.com/hyperstructure/fctl/pull/641))
- **web:** Show where snapshots go, their settings and a session's ([#643](https://github.com/hyperstructure/fctl/pull/643))
- **web:** Show pools on the Runners tab, and choose one in a project ([#644](https://github.com/hyperstructure/fctl/pull/644))
- **web:** Make a pool step by step, with what each cloud needs ([#645](https://github.com/hyperstructure/fctl/pull/645))

### Fixes

- **host:** Keep sandboxes off cloud metadata services ([#631](https://github.com/hyperstructure/fctl/pull/631))
- **control:** Let accounts that admin tokens make sign in with Google ([#632](https://github.com/hyperstructure/fctl/pull/632))
- **host:** Restart Apple's container when its sandboxes lose the network ([#637](https://github.com/hyperstructure/fctl/pull/637))
- **control:** Keep autopilots trying after their sessions fail ([#638](https://github.com/hyperstructure/fctl/pull/638))
- **control:** Sign people out when an admin unlinks their Google account ([#647](https://github.com/hyperstructure/fctl/pull/647))
- **web:** Keep members' pools out of projects, and pass on pool capacity ([#648](https://github.com/hyperstructure/fctl/pull/648))

### Documentation

- Add guides for organizations that run fctl in their own cloud ([#633](https://github.com/hyperstructure/fctl/pull/633))

## 0.37.1 (2026-11-22)

### Features

- **autopilot:** Delete stale memory notes once they crowd the memory ([#611](https://github.com/hyperstructure/fctl/pull/611))
- **memory:** Delete stale notes after as many days as a project chooses ([#612](https://github.com/hyperstructure/fctl/pull/612))

### Fixes

- **web:** Show images at full size in the lightbox in Safari ([#607](https://github.com/hyperstructure/fctl/pull/607))

### Documentation

- Say OIDC where people look for identity tokens ([#608](https://github.com/hyperstructure/fctl/pull/608))
- Show how to run sessions in an image on another base ([#610](https://github.com/hyperstructure/fctl/pull/610))

## 0.37.0 (2026-11-20)

### Features

- Let agents prove who they are with OIDC identity tokens ([#604](https://github.com/hyperstructure/fctl/pull/604))
- **control:** Hand autopilots off when their runner drains or is gone ([#605](https://github.com/hyperstructure/fctl/pull/605))

### Fixes

- **web:** Keep a file's name whole while its directory can give way ([#603](https://github.com/hyperstructure/fctl/pull/603))
- **control:** Send people who open an issuer to its discovery document ([#606](https://github.com/hyperstructure/fctl/pull/606))

## 0.36.2 (2026-11-19)

### Features

- **autopilot:** Help autopilots let go of files they no longer need ([#600](https://github.com/hyperstructure/fctl/pull/600))

### Fixes

- **web:** Put a line's facts under its text when they would crowd it ([#601](https://github.com/hyperstructure/fctl/pull/601))

## 0.36.1 (2026-11-19)

### Fixes

- **ci:** Wait for fctl.sh to serve a release before checking it ([#598](https://github.com/hyperstructure/fctl/pull/598))
- **host:** Stop Apple sandboxes whose VMs stop answering ([#599](https://github.com/hyperstructure/fctl/pull/599))

## 0.36.0 (2026-11-18)

### Features

- Run schedules on GitHub events, such as new issues and merges ([#578](https://github.com/hyperstructure/fctl/pull/578))
- Cap the sessions an event schedule starts in an hour and a day ([#580](https://github.com/hyperstructure/fctl/pull/580))
- **reviews:** Let projects choose how many review rounds agents get ([#579](https://github.com/hyperstructure/fctl/pull/579))
- Webhooks post what agents do to your tools, signed, with retries ([#581](https://github.com/hyperstructure/fctl/pull/581))
- Provision people with admin tokens on self-hosted instances ([#584](https://github.com/hyperstructure/fctl/pull/584))
- Service accounts that start agents for the people who allow them ([#587](https://github.com/hyperstructure/fctl/pull/587))
- **host:** List the autopilots that wake on a runner in its status ([#590](https://github.com/hyperstructure/fctl/pull/590))
- Let instance admins keep creating workspaces to themselves ([#593](https://github.com/hyperstructure/fctl/pull/593))
- Let instance admins choose how many workspaces people can be in ([#596](https://github.com/hyperstructure/fctl/pull/596))

### Fixes

- **web:** Load the app's pages without waiting on its service worker ([#582](https://github.com/hyperstructure/fctl/pull/582))
- Run event schedules anyone on GitHub can start at triage by default ([#597](https://github.com/hyperstructure/fctl/pull/597))
- Close access gaps found in a security pass of the newest features ([#595](https://github.com/hyperstructure/fctl/pull/595))

### Documentation

- A page for organizations: provisioning, service accounts, webhooks ([#588](https://github.com/hyperstructure/fctl/pull/588))
- Say which service account refusals name on_behalf_of ([#589](https://github.com/hyperstructure/fctl/pull/589))

### Other changes

- Say the webhook tests' secret is Standard Webhooks' example ([#583](https://github.com/hyperstructure/fctl/pull/583))
- **web:** Wait for queries to answer in the pull request card's tests ([#586](https://github.com/hyperstructure/fctl/pull/586))

## 0.35.3 (2026-11-16)

### Features

- **web:** Count down to an autopilot's handoff on its context meter ([#575](https://github.com/hyperstructure/fctl/pull/575))
- **autopilot:** Tell sessions it started them and wrote its messages ([#576](https://github.com/hyperstructure/fctl/pull/576))
- **autopilot:** Make the schedule runs it starts its sessions ([#577](https://github.com/hyperstructure/fctl/pull/577))

## 0.35.2 (2026-11-16)

### Features

- **autopilot:** Pass on an autopilot's fourth round of lessons ([#571](https://github.com/hyperstructure/fctl/pull/571))
- **cli:** Send a message at most once with fctl send --key ([#574](https://github.com/hyperstructure/fctl/pull/574))

## 0.35.1 (2026-11-16)

### Features

- **web:** Ask before a message goes to an autopilot's earlier session ([#562](https://github.com/hyperstructure/fctl/pull/562))
- **web:** Show a project's older sessions ([#565](https://github.com/hyperstructure/fctl/pull/565))
- **web:** The audit log reads in sentences ([#567](https://github.com/hyperstructure/fctl/pull/567))
- **web:** Tab strips fade where more tabs lie past the edge ([#569](https://github.com/hyperstructure/fctl/pull/569))
- **web:** Missing pages say what happened and lead back ([#566](https://github.com/hyperstructure/fctl/pull/566))

### Fixes

- **web:** Disabled primary buttons look neutral, not olive ([#563](https://github.com/hyperstructure/fctl/pull/563))
- **web:** The Agent Floor's greeting reads over its scene ([#564](https://github.com/hyperstructure/fctl/pull/564))
- **web:** Keyboard hints name the keys there are ([#568](https://github.com/hyperstructure/fctl/pull/568))
- **web:** A session's header doesn't say its status twice ([#570](https://github.com/hyperstructure/fctl/pull/570))

### Other changes

- **xtask:** Shoot only what fctl.sh's Autopilots page shows ([#561](https://github.com/hyperstructure/fctl/pull/561))

## 0.35.0 (2026-11-15)

### Features

- **web:** Close the lightbox by pulling an image down ([#549](https://github.com/hyperstructure/fctl/pull/549))
- **autopilot:** Pass on an autopilot's third round of lessons ([#548](https://github.com/hyperstructure/fctl/pull/548))
- **autopilot:** Say why a session ended its turn without a word ([#554](https://github.com/hyperstructure/fctl/pull/554))
- **autopilot:** Keep files across an autopilot's sessions ([#555](https://github.com/hyperstructure/fctl/pull/555))
- **autopilot:** Hold its messages until its session limit has room ([#556](https://github.com/hyperstructure/fctl/pull/556))
- **xtask:** Put the demo's farm portal on autopilot ([#560](https://github.com/hyperstructure/fctl/pull/560))
- **autopilot:** Pass files to and from the sessions an autopilot starts ([#558](https://github.com/hyperstructure/fctl/pull/558))
- **autopilot:** Wake autopilots as the checks after their merges end ([#557](https://github.com/hyperstructure/fctl/pull/557))

### Fixes

- **control:** Don't interrupt an agent with a merge it made itself ([#547](https://github.com/hyperstructure/fctl/pull/547))

## 0.34.3 (2026-11-14)

### Features

- **autopilot:** Pass on more lessons, and read the brief in parts ([#544](https://github.com/hyperstructure/fctl/pull/544))
- **autopilot:** Wake autopilots as their sessions' pull requests merge ([#546](https://github.com/hyperstructure/fctl/pull/546))

### Fixes

- **cli:** Find a session by its number however many came after it ([#545](https://github.com/hyperstructure/fctl/pull/545))

## 0.34.2 (2026-11-14)

### Features

- **autopilot:** Send an answer's files to the session the ask names ([#543](https://github.com/hyperstructure/fctl/pull/543))

## 0.34.1 (2026-11-14)

### Features

- **autopilot:** Pass on another autopilot's lessons; edit plan sections ([#538](https://github.com/hyperstructure/fctl/pull/538))
- **autopilot:** Wake autopilots after background waits, not before ([#539](https://github.com/hyperstructure/fctl/pull/539))

### Fixes

- **web:** Keep the iPhone app's header clear of iOS's frosted status bar ([#533](https://github.com/hyperstructure/fctl/pull/533))
- **web:** Show wide images whole in the transcript's thumbnails ([#534](https://github.com/hyperstructure/fctl/pull/534))
- **web:** Keep the iPhone app's header closer to the status bar ([#535](https://github.com/hyperstructure/fctl/pull/535))
- **autopilot:** Don't report sessions moved to its new subscription ([#536](https://github.com/hyperstructure/fctl/pull/536))
- **agent:** Keep the memory a conversation started with when it resumes ([#537](https://github.com/hyperstructure/fctl/pull/537))
- **agent:** Tell agents their branch's number isn't an issue's ([#540](https://github.com/hyperstructure/fctl/pull/540))

## 0.34.0 (2026-11-12)

### Features

- **autopilot:** Brief autopilots with what running a project taught one ([#524](https://github.com/hyperstructure/fctl/pull/524))
- **agent:** Warn a session before its sandbox runs out of memory ([#530](https://github.com/hyperstructure/fctl/pull/530))
- **autopilot:** Tell autopilots what their sessions said and heard ([#529](https://github.com/hyperstructure/fctl/pull/529))
- **web:** Keep an app log, and reload the app when it shows nothing ([#526](https://github.com/hyperstructure/fctl/pull/526))
- **web:** Warn that autopilots are token hungry ([#532](https://github.com/hyperstructure/fctl/pull/532))

### Fixes

- **reviews:** Answer Already when a review start loses a race ([#519](https://github.com/hyperstructure/fctl/pull/519))
- **agent:** Carry on with a turn Claude Code exits in ([#520](https://github.com/hyperstructure/fctl/pull/520))
- **web:** Reopen the iPhone app on the page it was left on ([#525](https://github.com/hyperstructure/fctl/pull/525))
- **cli:** Try fctl send again when the control plane fails for a moment ([#527](https://github.com/hyperstructure/fctl/pull/527))
- **web:** Line up the Seen check with a steering note's author and time ([#531](https://github.com/hyperstructure/fctl/pull/531))

### Other changes

- Keep worker-build's downloaded tools in a cache ([#518](https://github.com/hyperstructure/fctl/pull/518))
- **control:** Race two review starts against a stand-in for D1 ([#528](https://github.com/hyperstructure/fctl/pull/528))

## 0.33.6 (2026-11-11)

### Features

- **autopilot:** Pass screenshots on to its sessions as published links ([#516](https://github.com/hyperstructure/fctl/pull/516))

## 0.33.5 (2026-11-11)

### Features

- **autopilot:** Hand off to a fresh session when people ask ([#512](https://github.com/hyperstructure/fctl/pull/512))

### Fixes

- **control:** Keep D1 in step with sessions so a failed one resumes ([#513](https://github.com/hyperstructure/fctl/pull/513))
- **web:** Keep the header below the status bar in the iPhone app ([#514](https://github.com/hyperstructure/fctl/pull/514))
- **web:** Stop a stalled start leaving the app blank ([#515](https://github.com/hyperstructure/fctl/pull/515))

## 0.33.4 (2026-11-11)

### Features

- **autopilot:** Link a schedule it ran to the session the run started ([#510](https://github.com/hyperstructure/fctl/pull/510))
- Autopilots tend people's pull requests and show in their session ([#511](https://github.com/hyperstructure/fctl/pull/511))

## 0.33.3 (2026-11-10)

### Features

- Choose the context size Claude compacts a project's sessions near ([#506](https://github.com/hyperstructure/fctl/pull/506))
- **autopilot:** Hand off to a fresh session past a context size ([#508](https://github.com/hyperstructure/fctl/pull/508))

### Fixes

- Notify about an autopilot's sessions only when they ask ([#509](https://github.com/hyperstructure/fctl/pull/509))
- **host:** Show how far image pulls are and retry broken-off ones ([#507](https://github.com/hyperstructure/fctl/pull/507))

## 0.33.2 (2026-11-10)

### Features

- **web:** Give the workspace and admin pages' tabs icons ([#504](https://github.com/hyperstructure/fctl/pull/504))
- Move sessions and autopilots to another Claude subscription ([#505](https://github.com/hyperstructure/fctl/pull/505))

## 0.33.1 (2026-11-10)

### Features

- **web:** Tidy a project's tabs and split its settings into pages ([#497](https://github.com/hyperstructure/fctl/pull/497))
- **web:** Show a project's autopilot in the sidebar ([#498](https://github.com/hyperstructure/fctl/pull/498))
- Let an autopilot's owner keep it on their subscription ([#500](https://github.com/hyperstructure/fctl/pull/500))

### Fixes

- Name model IDs by family and version; autopilots use aliases ([#499](https://github.com/hyperstructure/fctl/pull/499))
- **web:** Scroll the sidebar's views with its workspaces on phones ([#501](https://github.com/hyperstructure/fctl/pull/501))
- **web:** Keep the autopilot and thinking icons' comets from coming back ([#502](https://github.com/hyperstructure/fctl/pull/502))
- **web:** Open the session when a notification is tapped on an iPhone ([#503](https://github.com/hyperstructure/fctl/pull/503))

## 0.33.0 (2026-11-09)

### Features

- **web:** Remove the borders around the sidebars and session header ([#490](https://github.com/hyperstructure/fctl/pull/490))
- **web:** Keep swipes from a phone's screen edges in the app ([#492](https://github.com/hyperstructure/fctl/pull/492))
- Put a project on autopilot (experimental) ([#494](https://github.com/hyperstructure/fctl/pull/494))

### Fixes

- **web:** Keep New workspace full height in a scrolled sidebar ([#491](https://github.com/hyperstructure/fctl/pull/491))
- **web:** Keep no page history in the app on an iPhone's Home Screen ([#493](https://github.com/hyperstructure/fctl/pull/493))
- Leave done sessions out of Needs you after an answer ([#496](https://github.com/hyperstructure/fctl/pull/496))

## 0.32.2 (2026-11-08)

### Features

- **web:** Make the session view in turns the only one ([#480](https://github.com/hyperstructure/fctl/pull/480))
- **web:** Keep the session's title in the header at the top of the page ([#482](https://github.com/hyperstructure/fctl/pull/482))
- **web:** Darken the dark theme's backgrounds to near black ([#483](https://github.com/hyperstructure/fctl/pull/483))

### Fixes

- **host:** Retry the firecracker driver's downloads that may pass ([#485](https://github.com/hyperstructure/fctl/pull/485))
- **xtask:** Run wrangler again when Cloudflare's API can't answer it ([#486](https://github.com/hyperstructure/fctl/pull/486))
- **web:** Open a session at its bottom when coming from another one ([#488](https://github.com/hyperstructure/fctl/pull/488))
- **web:** End the transcript with the agent's question on a phone ([#489](https://github.com/hyperstructure/fctl/pull/489))

### Documentation

- Point to the web app's design docs in hyperstructure/design ([#479](https://github.com/hyperstructure/fctl/pull/479))

### Other changes

- **xtask:** Shoot sessions in the new view, with an agent's question ([#481](https://github.com/hyperstructure/fctl/pull/481))

## 0.32.1 (2026-11-08)

### Features

- **web:** Hide a resting session from the sidebar on hover ([#468](https://github.com/hyperstructure/fctl/pull/468))
- **web:** Split Settings into pages, with a navigation beside them ([#471](https://github.com/hyperstructure/fctl/pull/471))
- **web:** Redesign the rows of session and project lists ([#470](https://github.com/hyperstructure/fctl/pull/470))
- **web:** Choose a color of a workspace's own ([#473](https://github.com/hyperstructure/fctl/pull/473))
- **web:** Try a new session view that reads in turns ([#474](https://github.com/hyperstructure/fctl/pull/474))
- **web:** The new session view's plan, glance and hand-over ([#475](https://github.com/hyperstructure/fctl/pull/475))
- **web:** The now line names background work and rolls in each step ([#476](https://github.com/hyperstructure/fctl/pull/476))
- **web:** A retrospective at a glance and a pulse for thinking ([#477](https://github.com/hyperstructure/fctl/pull/477))

### Fixes

- **web:** Show the icon picker and shortcuts sheet whole in Safari 26 ([#469](https://github.com/hyperstructure/fctl/pull/469))

## 0.32.0 (2026-11-07)

### Features

- **web:** Beer, factory, voting and cooking icons for projects ([#451](https://github.com/hyperstructure/fctl/pull/451))
- **web:** Hide the tickets link under the project in the sidebar ([#452](https://github.com/hyperstructure/fctl/pull/452))
- **web:** Choose a color of a project icon's own ([#453](https://github.com/hyperstructure/fctl/pull/453))
- **web:** Recommend a long-lived token when connecting Claude ([#454](https://github.com/hyperstructure/fctl/pull/454))
- **web:** Keep the pull requests page's Mine, tab and filter ([#456](https://github.com/hyperstructure/fctl/pull/456))
- **web:** Drag the folded sidebar out of its rail by its edge ([#459](https://github.com/hyperstructure/fctl/pull/459))
- **control:** Allow one data export a week, or as admins choose ([#460](https://github.com/hyperstructure/fctl/pull/460))
- **web:** Fold the sidebar with ⌘B, which European keyboards type ([#461](https://github.com/hyperstructure/fctl/pull/461))
- Let people keep their Claude token out of sandboxes ([#462](https://github.com/hyperstructure/fctl/pull/462))
- **web:** List every keyboard shortcut and start sessions from anywhere ([#463](https://github.com/hyperstructure/fctl/pull/463))
- Let people name their authenticator app ([#466](https://github.com/hyperstructure/fctl/pull/466))

### Fixes

- **web:** Focus a dialog itself as it opens, not its X ([#457](https://github.com/hyperstructure/fctl/pull/457))
- Leave sessions whose pull requests merged out of Needs you ([#455](https://github.com/hyperstructure/fctl/pull/455))
- Close the access gaps a security review found ([#458](https://github.com/hyperstructure/fctl/pull/458))
- **web:** Serve fctl's icon at /favicon.ico instead of the app's page ([#465](https://github.com/hyperstructure/fctl/pull/465))

### Documentation

- Show the web app as it looks now in the README ([#467](https://github.com/hyperstructure/fctl/pull/467))

### Other changes

- **xtask:** Give the demo's projects icons, shoot fctl.sh's tiles ([#464](https://github.com/hyperstructure/fctl/pull/464))

## 0.31.0 (2026-11-07)

### Features

- Projects keep an icon, chosen from IconMCP's ([#440](https://github.com/hyperstructure/fctl/pull/440))
- **host:** Save and resume the state of jailed Firecracker VMs ([#439](https://github.com/hyperstructure/fctl/pull/439))
- Agents ask people for their input with fctl ask ([#441](https://github.com/hyperstructure/fctl/pull/441))
- A page of pull requests, sorted by what each needs next ([#442](https://github.com/hyperstructure/fctl/pull/442))
- **web:** The sidebar as a tree, with what needs you and pull requests ([#443](https://github.com/hyperstructure/fctl/pull/443))
- **host:** Unpack a Firecracker image's layers as they download ([#444](https://github.com/hyperstructure/fctl/pull/444))
- Answer agents from a redesigned pull requests page ([#448](https://github.com/hyperstructure/fctl/pull/448))
- **web:** More project icons, and an icon picker that fits phones ([#449](https://github.com/hyperstructure/fctl/pull/449))

### Fixes

- **host:** Build fctl for macOS again, and check it in CI ([#450](https://github.com/hyperstructure/fctl/pull/450))

### Documentation

- Restore how jailed Firecracker VMs save and resume their state ([#447](https://github.com/hyperstructure/fctl/pull/447))

## 0.30.2 (2026-11-07)

### Features

- **host:** Run Firecracker VMs through the jailer on root hosts ([#434](https://github.com/hyperstructure/fctl/pull/434))
- **host:** Build projects' images with BuildKit in Firecracker VMs ([#432](https://github.com/hyperstructure/fctl/pull/432))
- **host:** Keep Firecracker images over the images they're built on ([#433](https://github.com/hyperstructure/fctl/pull/433))
- **host:** Resume stopped Firecracker sandboxes where they were ([#431](https://github.com/hyperstructure/fctl/pull/431))
- **host:** Share package caches with Firecracker sandboxes ([#430](https://github.com/hyperstructure/fctl/pull/430))

### Fixes

- **host:** Give Firecracker VMs a network on Ubuntu, and boot them in CI ([#429](https://github.com/hyperstructure/fctl/pull/429))

## 0.30.1 (2026-11-06)

### Features

- Tell sessions when their runner runs short of disk, and pause VMs ([#418](https://github.com/hyperstructure/fctl/pull/418))
- Keep sessions queued until a runner's driver is ready ([#419](https://github.com/hyperstructure/fctl/pull/419))
- Let schedules keep their sessions off session lists ([#425](https://github.com/hyperstructure/fctl/pull/425))

### Fixes

- Pass a Claude sign-in on when its runner's driver isn't ready ([#423](https://github.com/hyperstructure/fctl/pull/423))
- **cli:** Say what Firecracker lacks when no driver is ready ([#426](https://github.com/hyperstructure/fctl/pull/426))
- **host:** Probe the driver in use every minute while it is ready ([#422](https://github.com/hyperstructure/fctl/pull/422))
- **host:** Don't take a VM's just-started process for another ([#428](https://github.com/hyperstructure/fctl/pull/428))

## 0.30.0 (2026-11-06)

### Features

- **web:** Drag the phone sidebar open from the screen's edge and closed ([#404](https://github.com/hyperstructure/fctl/pull/404))
- Let agents triage, labeling and commenting on tickets alone ([#412](https://github.com/hyperstructure/fctl/pull/412))
- **host:** Let hosts run fctl-agent as the sandbox's user, not root ([#414](https://github.com/hyperstructure/fctl/pull/414))

### Fixes

- **xtask:** Make the diff video's frames the same on every machine ([#402](https://github.com/hyperstructure/fctl/pull/402))
- **agent:** Show untracked files in new directories as changes ([#407](https://github.com/hyperstructure/fctl/pull/407))
- Keep review findings until a session lists the pull request ([#408](https://github.com/hyperstructure/fctl/pull/408))
- Run fctl-agent as root, out of reach of the agent's commands ([#409](https://github.com/hyperstructure/fctl/pull/409))
- **host:** Set up Docker on Linux hosts and say why it refuses them ([#411](https://github.com/hyperstructure/fctl/pull/411))
- **host:** Release the image store's lock even while a command starts ([#416](https://github.com/hyperstructure/fctl/pull/416))
- **agent:** Let go of the supervisor's lock even while a command starts ([#417](https://github.com/hyperstructure/fctl/pull/417))

### Documentation

- Label issues by the new areas and track every repository's here ([#405](https://github.com/hyperstructure/fctl/pull/405))
- Tell runners from hosts in the docs, the web app and the CLI ([#406](https://github.com/hyperstructure/fctl/pull/406))

## 0.29.2 (2026-11-06)

### Features

- Let a project keep 1,000 memory notes ([#399](https://github.com/hyperstructure/fctl/pull/399))
- **web:** Animate the agent's changes into the diffs as it makes them ([#398](https://github.com/hyperstructure/fctl/pull/398))
- **web:** Write a rewritten line in from where it changed ([#400](https://github.com/hyperstructure/fctl/pull/400))
- **xtask:** Record the video of a session's diffs following its agent ([#401](https://github.com/hyperstructure/fctl/pull/401))

### Fixes

- **web:** Scroll the page again after closing the diffs on a phone ([#392](https://github.com/hyperstructure/fctl/pull/392))
- **web:** Close the details sheet when its link opens another session ([#396](https://github.com/hyperstructure/fctl/pull/396))
- Keep the model alias a session asked for once Claude names its ID ([#393](https://github.com/hyperstructure/fctl/pull/393))

## 0.29.1 (2026-11-05)

### Features

- **web:** Read all changed files' diffs in one scroll, and find in them ([#388](https://github.com/hyperstructure/fctl/pull/388))
- Change a running session's model and effort level ([#389](https://github.com/hyperstructure/fctl/pull/389))

### Fixes

- **web:** Highlight code in diffs and answers on app.fctl.sh ([#387](https://github.com/hyperstructure/fctl/pull/387))

## 0.29.0 (2026-11-05)

### Features

- Open each changed file's diff, highlighted, from the session page ([#386](https://github.com/hyperstructure/fctl/pull/386))

### Fixes

- Say when a GitHub account has no repository to connect yet ([#384](https://github.com/hyperstructure/fctl/pull/384))
- Run review agents on the subscription of whoever changes them ([#385](https://github.com/hyperstructure/fctl/pull/385))

## 0.28.1 (2026-11-05)

### Features

- Open each changed file's diff, highlighted, from the session page ([#386](https://github.com/hyperstructure/fctl/pull/386))

### Fixes

- Say when a GitHub account has no repository to connect yet ([#384](https://github.com/hyperstructure/fctl/pull/384))

## 0.28.0 (2026-11-05)

### Features

- Show people's Gravatar while they have no picture of their own ([#380](https://github.com/hyperstructure/fctl/pull/380))
- Enroll runners with a workspace's enrollment token ([#381](https://github.com/hyperstructure/fctl/pull/381))
- Enrollment tokens for a member's own sessions ([#382](https://github.com/hyperstructure/fctl/pull/382))
- **web:** List recent sessions of every workspace in the sidebar ([#383](https://github.com/hyperstructure/fctl/pull/383))

### Fixes

- **control:** Read data exports from D1 in pages ([#372](https://github.com/hyperstructure/fctl/pull/372))
- **web:** Keep long invited addresses inside the Google sign-in button ([#373](https://github.com/hyperstructure/fctl/pull/373))
- **host:** Start Apple's container service when it isn't running ([#379](https://github.com/hyperstructure/fctl/pull/379))

## 0.27.4 (2026-11-02)

### Documentation

- Walk through the GitHub, review and Linear apps' setup forms ([#368](https://github.com/hyperstructure/fctl/pull/368))

### Other changes

- **deps:** Bump wrangler to 4.156.1 for workerd with Brotli 1.2.1 ([#371](https://github.com/hyperstructure/fctl/pull/371))

## 0.27.3 (2026-11-01)

### Features

- Name Claude Ultra plans and hide the 5-hour limit they dropped ([#367](https://github.com/hyperstructure/fctl/pull/367))

### Fixes

- **agent:** Push branches GitHub lacks only when they are the session's ([#365](https://github.com/hyperstructure/fctl/pull/365))
- **web:** Keep the new workspace's avatar still when the slug hint wraps ([#366](https://github.com/hyperstructure/fctl/pull/366))

## 0.27.2 (2026-10-31)

### Fixes

- **web:** List a session's open pull requests before merged ones ([#362](https://github.com/hyperstructure/fctl/pull/362))
- **web:** Keep words whole in Markdown tables' cells ([#363](https://github.com/hyperstructure/fctl/pull/363))
- **control:** Resolve review findings on lines the diff doesn't show ([#364](https://github.com/hyperstructure/fctl/pull/364))

## 0.27.1 (2026-10-30)

### Fixes

- **web:** Close the sidebar on phones when search opens a page ([#348](https://github.com/hyperstructure/fctl/pull/348))
- **web:** Keep the bars on screen after the iOS app switcher ([#350](https://github.com/hyperstructure/fctl/pull/350))
- **control:** Keep runners from acting for sessions their person lost ([#353](https://github.com/hyperstructure/fctl/pull/353))
- **control:** Keep GitHub review state and findings within the workspace ([#354](https://github.com/hyperstructure/fctl/pull/354))
- **control:** End workspaces' connections when their app is uninstalled ([#355](https://github.com/hyperstructure/fctl/pull/355))
- Confirm it's you before linking a Linear account ([#357](https://github.com/hyperstructure/fctl/pull/357))
- **cli:** Print titles and names without what terminals act on ([#358](https://github.com/hyperstructure/fctl/pull/358))
- **web:** Warn against approving a confirmation someone else started ([#359](https://github.com/hyperstructure/fctl/pull/359))
- **control:** Stop reading request bodies once they pass their limit ([#360](https://github.com/hyperstructure/fctl/pull/360))

### Documentation

- Describe fctl's main features in the README ([#349](https://github.com/hyperstructure/fctl/pull/349))
- Show the features as a grid of their scenes in the README ([#351](https://github.com/hyperstructure/fctl/pull/351))
- Add a self-hosting section to the README ([#352](https://github.com/hyperstructure/fctl/pull/352))

## 0.27.0 (2026-10-29)

### Features

- Let projects choose whether drafts get reviews ([#340](https://github.com/hyperstructure/fctl/pull/340))
- **host:** Run sessions in Firecracker microVMs on Linux hosts ([#344](https://github.com/hyperstructure/fctl/pull/344))

### Fixes

- Let Google Search show the app's favicon, yellow to the edges ([#347](https://github.com/hyperstructure/fctl/pull/347))

### Other changes

- **deps:** Bump seroval from 1.6.9 to 1.7.5 ([#343](https://github.com/hyperstructure/fctl/pull/343))
- **release:** Build the sandbox image as soon as a release is out ([#346](https://github.com/hyperstructure/fctl/pull/346))

## 0.26.1 (2026-10-29)

### Features

- Let @fctl-sh and @fctl-review mentions address the agent ([#338](https://github.com/hyperstructure/fctl/pull/338))
- **web:** Pick the task boxes' placeholders at random from fun lines ([#341](https://github.com/hyperstructure/fctl/pull/341))

### Fixes

- **web:** Show the composers' focus with their shadow, not a yellow ring ([#337](https://github.com/hyperstructure/fctl/pull/337))
- **web:** Make the composers' focus shadow more subtle ([#339](https://github.com/hyperstructure/fctl/pull/339))

### Documentation

- **release:** Say the Homebrew tap merges its bump once checks pass ([#342](https://github.com/hyperstructure/fctl/pull/342))

## 0.26.0 (2026-10-29)

### Features

- Let projects take tickets from several Linear teams ([#331](https://github.com/hyperstructure/fctl/pull/331))
- Let review agents post as a GitHub App of their own ([#332](https://github.com/hyperstructure/fctl/pull/332))
- Flag paused review rounds and let people continue them ([#335](https://github.com/hyperstructure/fctl/pull/335))
- Let review agents sum pull requests up in their descriptions ([#336](https://github.com/hyperstructure/fctl/pull/336))

### Fixes

- **web:** Keep the list of repositories to add in sight on phones ([#330](https://github.com/hyperstructure/fctl/pull/330))
- **web:** Widen the session page's rail to 340px ([#333](https://github.com/hyperstructure/fctl/pull/333))
- **host:** Keep what the control plane names to the host's own places ([#329](https://github.com/hyperstructure/fctl/pull/329))
- **control:** Keep Linear lists, teams and ticket calls within reach ([#328](https://github.com/hyperstructure/fctl/pull/328))
- **control:** Confirm it's you before connecting a Claude subscription ([#326](https://github.com/hyperstructure/fctl/pull/326))
- **control:** Let invitations count only while their sender is an admin ([#325](https://github.com/hyperstructure/fctl/pull/325))
- **control:** Stop sign-in leftovers from outliving roles and passwords ([#327](https://github.com/hyperstructure/fctl/pull/327))
- Read GitHub App keys pasted on one line, and say why one fails ([#334](https://github.com/hyperstructure/fctl/pull/334))

## 0.25.1 (2026-10-28)

### Features

- Move Linear tickets through In Progress, In Review and Done ([#322](https://github.com/hyperstructure/fctl/pull/322))
- Let people choose what agents call them ([#323](https://github.com/hyperstructure/fctl/pull/323))
- **web:** Review a session's pull request again from its page ([#324](https://github.com/hyperstructure/fctl/pull/324))

### Documentation

- Tell personal agents to ask for a full sign-in or a project token ([#321](https://github.com/hyperstructure/fctl/pull/321))

## 0.25.0 (2026-10-28)

### Features

- **web:** Move the task box to the workspace the Agent Floor shows ([#296](https://github.com/hyperstructure/fctl/pull/296))
- Add pull request and issue rules that projects can change ([#299](https://github.com/hyperstructure/fctl/pull/299))
- **web:** Choose a project's repositories from a list ([#302](https://github.com/hyperstructure/fctl/pull/302))
- Let admins reserve slugs, and give taken ones a random ending ([#305](https://github.com/hyperstructure/fctl/pull/305))
- Show fctl's review of each pull request apart from its checks ([#310](https://github.com/hyperstructure/fctl/pull/310))
- Let projects choose which repositories review agents review ([#309](https://github.com/hyperstructure/fctl/pull/309))
- Link review sessions to the session that opened the pull request ([#316](https://github.com/hyperstructure/fctl/pull/316))
- **xtask:** Add a Linear stand-in to cargo xtask dev and its smoke test ([#320](https://github.com/hyperstructure/fctl/pull/320))

### Fixes

- Catch a default or base branch the repository doesn't have ([#298](https://github.com/hyperstructure/fctl/pull/298))
- **web:** Move the task box to a workspace's first project in your order ([#301](https://github.com/hyperstructure/fctl/pull/301))
- **control:** Give Linear's pause note the delegator's time zone ([#297](https://github.com/hyperstructure/fctl/pull/297))
- **host:** Say plainly when fctl host commands run without a host ([#304](https://github.com/hyperstructure/fctl/pull/304))
- **web:** Let ⌘← and ⌘→ go back and forward from the Agent Floor ([#306](https://github.com/hyperstructure/fctl/pull/306))
- **agent:** Say Playwright's browsers are shared only when they are ([#308](https://github.com/hyperstructure/fctl/pull/308))
- **web:** Widen the session page's rail so fctl's review fits ([#311](https://github.com/hyperstructure/fctl/pull/311))
- **host:** Read a Linux host's log from the journal ([#317](https://github.com/hyperstructure/fctl/pull/317))
- **host:** Keep color codes out of the host's log ([#319](https://github.com/hyperstructure/fctl/pull/319))

### Documentation

- Drop the npm move from the roadmap and tick the real-Claude checks ([#295](https://github.com/hyperstructure/fctl/pull/295))

### Other changes

- Pin docs that a failed run left behind, and never older ones ([#307](https://github.com/hyperstructure/fctl/pull/307))
- Approve esbuild's and workerd's npm install scripts ([#314](https://github.com/hyperstructure/fctl/pull/314))
- Let npm 12 install the design package, a git dependency ([#315](https://github.com/hyperstructure/fctl/pull/315))

## 0.24.3 (2026-10-27)

### Features

- **web:** Show times on the browser's clock, or a 24-hour one ([#293](https://github.com/hyperstructure/fctl/pull/293))

### Documentation

- Say fctl is open source and app.fctl.sh a managed control plane ([#292](https://github.com/hyperstructure/fctl/pull/292))

## 0.24.2 (2026-10-26)

### Features

- Count starting a session as being active in the admin list ([#290](https://github.com/hyperstructure/fctl/pull/290))
- Show thumbnails of the images agents read, kept for a week ([#291](https://github.com/hyperstructure/fctl/pull/291))

## 0.24.1 (2026-10-26)

### Breaking changes

- Upload profile pictures instead of linking to them ([#288](https://github.com/hyperstructure/fctl/pull/288))

### Features

- **web:** Calm the sign-in sky and make early access easier to spot ([#285](https://github.com/hyperstructure/fctl/pull/285))
- **control:** Let an instance redirect plain HTTP to HTTPS ([#286](https://github.com/hyperstructure/fctl/pull/286))
- **control:** Allow crawlers to read the favicon and touch icon ([#287](https://github.com/hyperstructure/fctl/pull/287))

### Fixes

- **web:** Keep Start on the home composer's row while it starts ([#284](https://github.com/hyperstructure/fctl/pull/284))

### Documentation

- Update the README's screenshot ([#283](https://github.com/hyperstructure/fctl/pull/283))

### Other changes

- **deps:** Bump undici and wrangler ([#289](https://github.com/hyperstructure/fctl/pull/289))

## 0.24.0 (2026-10-25)

### Features

- Let the primary instance owner be in any number of workspaces ([#263](https://github.com/hyperstructure/fctl/pull/263))
- **web:** Show the fctl logo in link previews ([#264](https://github.com/hyperstructure/fctl/pull/264))
- Add llms.txt, which tells agents what fctl is and how to drive it ([#267](https://github.com/hyperstructure/fctl/pull/267))
- Serve a sitemap of app.fctl.sh's public pages ([#265](https://github.com/hyperstructure/fctl/pull/265))
- **cli:** Add secrets, members, sharing, archiving and agent settings ([#270](https://github.com/hyperstructure/fctl/pull/270))
- **cli:** Set a project's name, description and default branch ([#272](https://github.com/hyperstructure/fctl/pull/272))
- **xtask:** Add cargo xtask demo, the demo cast in a lived-in stack ([#278](https://github.com/hyperstructure/fctl/pull/278))
- **xtask:** Shoot fctl.sh's feature pages from the demo ([#279](https://github.com/hyperstructure/fctl/pull/279))
- **cli:** Point agents to fctl.sh/llms.txt in fctl's help ([#276](https://github.com/hyperstructure/fctl/pull/276))
- **xtask:** Shoot fctl.sh's team page and its Google sign-in ([#282](https://github.com/hyperstructure/fctl/pull/282))

### Fixes

- **web:** Serve llms.txt as UTF-8 ([#268](https://github.com/hyperstructure/fctl/pull/268))
- **control:** Let crawlers read app.fctl.sh's sitemap ([#269](https://github.com/hyperstructure/fctl/pull/269))
- **web:** Keep the session page on screen after the iOS app switcher ([#274](https://github.com/hyperstructure/fctl/pull/274))
- **cli:** Line up the examples in fctl publish's and fctl review's help ([#277](https://github.com/hyperstructure/fctl/pull/277))
- **xtask:** Keep the demo's stand-in manifests out of dependency alerts ([#280](https://github.com/hyperstructure/fctl/pull/280))
- **xtask:** Shoot the feature pages' phones below iOS's status bar ([#281](https://github.com/hyperstructure/fctl/pull/281))

### Documentation

- Add a made-up cast for marketing screenshots and videos ([#275](https://github.com/hyperstructure/fctl/pull/275))

## 0.23.1 (2026-10-24)

### Features

- Let projects choose which apps' pull requests start reviews ([#262](https://github.com/hyperstructure/fctl/pull/262))

### Fixes

- **web:** Keep workspace invitations readable on phones ([#260](https://github.com/hyperstructure/fctl/pull/260))
- **web:** Say plainly when a workspace isn't connected to Linear ([#261](https://github.com/hyperstructure/fctl/pull/261))

## 0.23.0 (2026-10-24)

### Features

- **control:** Review Dependabot's pull requests without being asked ([#255](https://github.com/hyperstructure/fctl/pull/255))
- Let maintainers start sessions that reach GitHub's issues too ([#258](https://github.com/hyperstructure/fctl/pull/258))
- Find in a session's transcript, and search what all sessions said ([#259](https://github.com/hyperstructure/fctl/pull/259))

### Fixes

- Let projects choose a Linear team after connecting Linear ([#251](https://github.com/hyperstructure/fctl/pull/251))

### Documentation

- Move preview links to the roadmap's later list ([#257](https://github.com/hyperstructure/fctl/pull/257))

### Other changes

- Fix xtask tests that fail now and then with Text file busy ([#253](https://github.com/hyperstructure/fctl/pull/253))
- Make Dependabot's security updates pass the checks ([#254](https://github.com/hyperstructure/fctl/pull/254))
- **deps:** Bump happy-dom from 21.0.3 to 21.0.4 ([#252](https://github.com/hyperstructure/fctl/pull/252))

## 0.22.0 (2026-10-23)

### Features

- Choose how much agents write in pull request descriptions ([#243](https://github.com/hyperstructure/fctl/pull/243))
- **web:** Group a project's sessions by recency ([#245](https://github.com/hyperstructure/fctl/pull/245))
- Keep Claude tokens on your own runners instead of in fctl ([#244](https://github.com/hyperstructure/fctl/pull/244))
- **web:** Keep what's written in a project's task box ([#246](https://github.com/hyperstructure/fctl/pull/246))
- Start new projects with follow-ups on ([#249](https://github.com/hyperstructure/fctl/pull/249))
- Let projects choose a ticket tracker, and delegate Linear tickets ([#248](https://github.com/hyperstructure/fctl/pull/248))
- Update runners to new fctl releases automatically ([#250](https://github.com/hyperstructure/fctl/pull/250))

### Fixes

- **host:** Resume sessions whose Apple sandbox failed to stop ([#242](https://github.com/hyperstructure/fctl/pull/242))

## 0.21.0 (2026-10-23)

### Features

- Let comments, failed checks and merges bring agents back ([#228](https://github.com/hyperstructure/fctl/pull/228))
- Start sessions on a schedule, or when another tool asks ([#229](https://github.com/hyperstructure/fctl/pull/229))
- Show review findings in a few lines in the transcript ([#233](https://github.com/hyperstructure/fctl/pull/233))
- **web:** List a project's active sessions under it on a session's page ([#234](https://github.com/hyperstructure/fctl/pull/234))
- **web:** List a project's active sessions under it on its page too ([#237](https://github.com/hyperstructure/fctl/pull/237))
- Let merge conflicts bring agents back to their pull requests ([#238](https://github.com/hyperstructure/fctl/pull/238))
- Share package caches between a project's sessions on each runner ([#240](https://github.com/hyperstructure/fctl/pull/240))

### Fixes

- **control:** Look pull requests up fewer at a time when GitHub gives up ([#227](https://github.com/hyperstructure/fctl/pull/227))
- **xtask:** Run wrangler again when Cloudflare's API throttles it ([#230](https://github.com/hyperstructure/fctl/pull/230))
- **web:** Keep a start form's files in it while the session starts ([#231](https://github.com/hyperstructure/fctl/pull/231))
- **agent:** Stop review sessions as soon as their review is posted ([#235](https://github.com/hyperstructure/fctl/pull/235))
- Start new projects with claude.ai connectors off ([#236](https://github.com/hyperstructure/fctl/pull/236))
- Close access gaps found in a security pass ([#239](https://github.com/hyperstructure/fctl/pull/239))

## 0.20.1 (2026-10-23)

### Features

- Show how full Claude's context is on the session page ([#224](https://github.com/hyperstructure/fctl/pull/224))
- **control:** Put review summaries first, and hide them once addressed ([#226](https://github.com/hyperstructure/fctl/pull/226))
- Send review findings to the agent that opened the pull request ([#225](https://github.com/hyperstructure/fctl/pull/225))

## 0.20.0 (2026-10-22)

### Features

- Add review agents that review each new commit of pull requests ([#223](https://github.com/hyperstructure/fctl/pull/223))

## 0.19.0 (2026-10-22)

### Features

- **web:** Show the sidebar at once from a copy kept in the browser ([#210](https://github.com/hyperstructure/fctl/pull/210))
- Let agents update their session's retrospectives ([#211](https://github.com/hyperstructure/fctl/pull/211))
- **web:** Rename Home to Agent Floor and light its row up on hover ([#216](https://github.com/hyperstructure/fctl/pull/216))
- Confirm it's you with a passkey or a code before sensitive actions ([#222](https://github.com/hyperstructure/fctl/pull/222))

### Fixes

- **web:** Fit Start beside the task box's pickers on desktop ([#212](https://github.com/hyperstructure/fctl/pull/212))
- **web:** Say another GitHub account is optional once one is connected ([#214](https://github.com/hyperstructure/fctl/pull/214))
- Close the access gaps a security review of all of fctl found ([#215](https://github.com/hyperstructure/fctl/pull/215))
- **agent:** Keep sessions running while Claude takes subagents' reports ([#217](https://github.com/hyperstructure/fctl/pull/217))
- **control:** Count each check of a pull request by its latest run ([#218](https://github.com/hyperstructure/fctl/pull/218))
- **web:** Keep the Agent Floor's label bold in the sidebar ([#220](https://github.com/hyperstructure/fctl/pull/220))
- **web:** Close the phone sidebar at once when a link in it opens a page ([#221](https://github.com/hyperstructure/fctl/pull/221))

## 0.18.0 (2026-10-22)

### Features

- Limit access tokens, and what agents may do on GitHub ([#207](https://github.com/hyperstructure/fctl/pull/207))
- **web:** Load earlier activity as the reader scrolls up to it ([#208](https://github.com/hyperstructure/fctl/pull/208))

### Fixes

- **web:** Stop zoomed images jumping or switching pictures by mistake ([#202](https://github.com/hyperstructure/fctl/pull/202))
- **web:** Keep workspace names whole in Admin on phones ([#205](https://github.com/hyperstructure/fctl/pull/205))
- Warn about Claude plan limits only from 80% and say reached at 100% ([#206](https://github.com/hyperstructure/fctl/pull/206))
- Close the gaps a review found in limited access tokens ([#209](https://github.com/hyperstructure/fctl/pull/209))

## 0.17.1 (2026-10-22)

### Features

- Count the agent's thinking live instead of storing its progress ([#203](https://github.com/hyperstructure/fctl/pull/203))
- **web:** Open the search with ⌘P and ⌘⇧P as well as ⌘K ([#204](https://github.com/hyperstructure/fctl/pull/204))

### Fixes

- **web:** Open a session's page on a screenful of its transcript ([#200](https://github.com/hyperstructure/fctl/pull/200))

## 0.17.0 (2026-10-22)

### Features

- **web:** List ten changed files per repository, the rest a click away ([#190](https://github.com/hyperstructure/fctl/pull/190))
- Mark duplicate memory notes and replace several at once ([#191](https://github.com/hyperstructure/fctl/pull/191))
- **web:** Fold the agent's tool calls in a row into one line ([#192](https://github.com/hyperstructure/fctl/pull/192))
- **web:** Pinch or double-tap to zoom in on images in the lightbox ([#198](https://github.com/hyperstructure/fctl/pull/198))
- Let members run their sessions only on their own runners ([#199](https://github.com/hyperstructure/fctl/pull/199))

### Fixes

- **control:** Answer workspace invitations the same for every address ([#193](https://github.com/hyperstructure/fctl/pull/193))
- **control:** Let only a workspace's admins create its projects ([#194](https://github.com/hyperstructure/fctl/pull/194))
- **control:** Keep GitHub connections to their account, by id ([#195](https://github.com/hyperstructure/fctl/pull/195))
- **web:** Show the start shortcut as ⌘+Enter, with room around it ([#196](https://github.com/hyperstructure/fctl/pull/196))
- **web:** Slow and soften the shimmer over working labels ([#197](https://github.com/hyperstructure/fctl/pull/197))

## 0.16.1 (2026-10-22)

### Features

- **web:** Always show how to add a runner on a workspace's Runners tab ([#186](https://github.com/hyperstructure/fctl/pull/186))
- **web:** Ask people on the home page to update their runners' fctl ([#187](https://github.com/hyperstructure/fctl/pull/187))
- **web:** Show what subagents do under the calls that started them ([#188](https://github.com/hyperstructure/fctl/pull/188))

### Fixes

- Close the access gaps a security review of fctl found ([#189](https://github.com/hyperstructure/fctl/pull/189))

## 0.16.0 (2026-10-21)

### Features

- Choose the model and effort level as you start a session ([#179](https://github.com/hyperstructure/fctl/pull/179))
- Let agents keep a project memory and record retrospectives ([#185](https://github.com/hyperstructure/fctl/pull/185))

### Fixes

- **control:** Bring old sessions' pull requests up to date in one run ([#178](https://github.com/hyperstructure/fctl/pull/178))
- **web:** Drop the repositories beside the home composer's project list ([#180](https://github.com/hyperstructure/fctl/pull/180))
- **web:** Fit the model and effort lists beside the project on phones ([#182](https://github.com/hyperstructure/fctl/pull/182))
- **web:** Fit the home composer's controls on one line on phones ([#183](https://github.com/hyperstructure/fctl/pull/183))

### Documentation

- Explain which Claude sessions agents can list and message ([#181](https://github.com/hyperstructure/fctl/pull/181))
- Explain pull requests that merge while the webhook misses events ([#184](https://github.com/hyperstructure/fctl/pull/184))

## 0.15.0 (2026-10-21)

### Features

- **web:** Link the pull requests in session lists to GitHub ([#169](https://github.com/hyperstructure/fctl/pull/169))
- Show pull requests' state and checks, as GitHub's webhook says ([#176](https://github.com/hyperstructure/fctl/pull/176))
- **web:** Step through a session's images with arrow keys and swipes ([#177](https://github.com/hyperstructure/fctl/pull/177))
- **host:** Prepare Lima sandboxes on Debian 13, like the sandbox image ([#168](https://github.com/hyperstructure/fctl/pull/168))

### Fixes

- **control:** Keep people out of workspaces and accounts not theirs ([#171](https://github.com/hyperstructure/fctl/pull/171))
- **host:** Keep the host's home directory out of Lima sandboxes ([#172](https://github.com/hyperstructure/fctl/pull/172))
- **host:** Keep Docker sandboxes apart, and a host's files to its owner ([#173](https://github.com/hyperstructure/fctl/pull/173))
- **cli:** Open only the server's sign-in links and print sessions safely ([#174](https://github.com/hyperstructure/fctl/pull/174))

### Documentation

- Replace the README screenshot of app.fctl.sh ([#167](https://github.com/hyperstructure/fctl/pull/167))

### Other changes

- Run the checks in parallel jobs and deploy main sooner ([#170](https://github.com/hyperstructure/fctl/pull/170))
- Publish the standalone image sooner ([#175](https://github.com/hyperstructure/fctl/pull/175))

## 0.14.1 (2026-10-21)

### Fixes

- **web:** Scroll the search list, not the page, on iPhones and iPads ([#163](https://github.com/hyperstructure/fctl/pull/163))
- **web:** Show the whole details sheet on iPhones, and let it scroll ([#165](https://github.com/hyperstructure/fctl/pull/165))

### Documentation

- Add a screenshot of app.fctl.sh to the README ([#166](https://github.com/hyperstructure/fctl/pull/166))

### Other changes

- **release:** Start the Homebrew tap's bump as soon as a release is out ([#164](https://github.com/hyperstructure/fctl/pull/164))

## 0.14.0 (2026-10-20)

### Features

- **control:** Choose repositories after installing the GitHub App ([#161](https://github.com/hyperstructure/fctl/pull/161))

### Fixes

- **web:** Move the home page's workspace filter up, clear of Working now ([#158](https://github.com/hyperstructure/fctl/pull/158))
- **web:** Line up the invite form on the workspace People tab ([#159](https://github.com/hyperstructure/fctl/pull/159))
- **web:** Line up buttons with the fields and selects beside them ([#160](https://github.com/hyperstructure/fctl/pull/160))
- **control:** Workspaces require two-factor while the instance does ([#162](https://github.com/hyperstructure/fctl/pull/162))

## 0.13.0 (2026-10-20)

### Breaking changes

- **control:** Workspaces connect GitHub accounts with a GitHub sign-in ([#156](https://github.com/hyperstructure/fctl/pull/156))

### Features

- **web:** Fit the session header on phones, with its details in a sheet ([#153](https://github.com/hyperstructure/fctl/pull/153))

### Fixes

- **web:** Keep composer text above its controls and center select icons ([#146](https://github.com/hyperstructure/fctl/pull/146))
- **web:** Stop the session page jumping as you scroll up ([#148](https://github.com/hyperstructure/fctl/pull/148))
- **web:** Stop Apple's passkey notification on every visit to Settings ([#147](https://github.com/hyperstructure/fctl/pull/147))
- **web:** Show the sidebar properly every time it opens on a phone ([#149](https://github.com/hyperstructure/fctl/pull/149))
- **web:** Hide Claude app links from people who can't open them ([#150](https://github.com/hyperstructure/fctl/pull/150))
- **web:** Close a dropdown when you tap it again on iPhone and iPad ([#151](https://github.com/hyperstructure/fctl/pull/151))
- **web:** Stop Home's composer taking presses in its project list ([#152](https://github.com/hyperstructure/fctl/pull/152))
- **web:** Let the search palette's list scroll on phones and tablets ([#154](https://github.com/hyperstructure/fctl/pull/154))
- **agent:** List every pull request and diff changes from the merge base ([#157](https://github.com/hyperstructure/fctl/pull/157))

## 0.12.0 (2026-10-20)

### Features

- Open screenshots and videos in a lightbox on the session page ([#140](https://github.com/hyperstructure/fctl/pull/140))
- Show changes and pull requests while a session's turn runs ([#143](https://github.com/hyperstructure/fctl/pull/143))
- Let people ask for early access on app.fctl.sh, and invite them ([#145](https://github.com/hyperstructure/fctl/pull/145))

### Fixes

- **web:** Make the top bar and its menu button larger on phones ([#137](https://github.com/hyperstructure/fctl/pull/137))
- **web:** Fit every page to a phone's screen and turn off zooming ([#139](https://github.com/hyperstructure/fctl/pull/139))
- **web:** Make the sidebar's logo as large as the top bar's on phones ([#141](https://github.com/hyperstructure/fctl/pull/141))
- **web:** Put the menu button in a session's header on phones ([#142](https://github.com/hyperstructure/fctl/pull/142))
- **web:** Drop the lightbox's focus ring and download button on phones ([#144](https://github.com/hyperstructure/fctl/pull/144))

### Other changes

- Stop the standalone image rejecting new releases as not on main ([#138](https://github.com/hyperstructure/fctl/pull/138))

## 0.11.0 (2026-10-20)

### Features

- Explain how to set up a runner when a workspace has none ([#121](https://github.com/hyperstructure/fctl/pull/121))
- Run the control plane without Cloudflare, in one container ([#123](https://github.com/hyperstructure/fctl/pull/123))
- Let admins skip inviting people when setting up a workspace ([#125](https://github.com/hyperstructure/fctl/pull/125))
- List every pull request a session opens, with its repository ([#124](https://github.com/hyperstructure/fctl/pull/124))
- **web:** Rename the floor to Home, focus its task box, open it with ⌘K ([#127](https://github.com/hyperstructure/fctl/pull/127))
- **web:** Choose a project's model from a list, or type a model ID ([#130](https://github.com/hyperstructure/fctl/pull/130))
- Show the effort level Claude works at, next to its model ([#131](https://github.com/hyperstructure/fctl/pull/131))
- Drag workspaces and projects into the order you want ([#134](https://github.com/hyperstructure/fctl/pull/134))

### Fixes

- Count a session's turns, agent time and tokens while its turn runs ([#122](https://github.com/hyperstructure/fctl/pull/122))
- **web:** Stop pulling the session page back to the bottom ([#135](https://github.com/hyperstructure/fctl/pull/135))

### Documentation

- Show the 14 migrations a new standalone server applies ([#126](https://github.com/hyperstructure/fctl/pull/126))
- Count both 0014 migrations and say to keep them ([#128](https://github.com/hyperstructure/fctl/pull/128))

### Other changes

- Build the standalone image only for releases and changes to it ([#129](https://github.com/hyperstructure/fctl/pull/129))

## 0.10.1 (2026-10-20)

### Features

- **host:** Give back the space Apple sandboxes freed as they stop ([#120](https://github.com/hyperstructure/fctl/pull/120))

## 0.10.0 (2026-10-20)

### Features

- **cli:** Show runner ids and let add-runner default to this machine ([#113](https://github.com/hyperstructure/fctl/pull/113))
- **cli:** Show Claude connection ids and choose connections by name ([#114](https://github.com/hyperstructure/fctl/pull/114))
- Keep the floor's draft and count a project's other repositories ([#117](https://github.com/hyperstructure/fctl/pull/117))

### Fixes

- **web:** Load GitHub account avatars from the host the CSP allows ([#110](https://github.com/hyperstructure/fctl/pull/110))
- **web:** Line up the workspace dropdown in the admin runner form ([#111](https://github.com/hyperstructure/fctl/pull/111))
- **web:** List runners from control planes before workspaces ([#112](https://github.com/hyperstructure/fctl/pull/112))
- **web:** Give list rows the hover arrow's room on phones ([#115](https://github.com/hyperstructure/fctl/pull/115))
- **web:** Stop browsers filling saved logins into secret fields ([#116](https://github.com/hyperstructure/fctl/pull/116))
- **web:** Make the floor's hero shorter on phones ([#118](https://github.com/hyperstructure/fctl/pull/118))
- **web:** Fit the Claude plan meters on one line on phones ([#119](https://github.com/hyperstructure/fctl/pull/119))

## 0.9.0 (2026-10-20)

### Features

- Add workspaces with their own people, runners and GitHub accounts ([#109](https://github.com/hyperstructure/fctl/pull/109))

### Fixes

- **host:** Treat a container CLI that can't start as an error ([#107](https://github.com/hyperstructure/fctl/pull/107))
- **web:** Open the account menu above your name so you can sign out ([#108](https://github.com/hyperstructure/fctl/pull/108))

### Other changes

- Fix flaky tests that run a script right after writing it ([#106](https://github.com/hyperstructure/fctl/pull/106))

## 0.8.0 (2026-10-19)

### Features

- Add two-factor sign-in with authenticator apps (#103) and sign in with passkeys ([#104](https://github.com/hyperstructure/fctl/pull/104))

### Documentation

- Tell agents that only people with write access instruct them ([#98](https://github.com/hyperstructure/fctl/pull/98))
- List hyperstructure/sandbox among the other repositories ([#99](https://github.com/hyperstructure/fctl/pull/99))
- List Homebrew as an alternative way to install the CLI ([#101](https://github.com/hyperstructure/fctl/pull/101))

### Other changes

- Check agent skills against the Agent Skills specification ([#102](https://github.com/hyperstructure/fctl/pull/102))

## 0.7.0 (2026-10-18)

### Fixes

- **control:** Let sessions carry on when their runner comes back ([#94](https://github.com/hyperstructure/fctl/pull/94))

### Other changes

- Keep production secrets in the production environment ([#95](https://github.com/hyperstructure/fctl/pull/95))
- Drop the design deploy key now that the repositories are public ([#96](https://github.com/hyperstructure/fctl/pull/96))
- Protect main with rulesets and push releases with a deploy key ([#97](https://github.com/hyperstructure/fctl/pull/97))

## 0.6.0 (2026-10-18)

### Features

- Let hosts allow and build projects' sandbox images ([#88](https://github.com/hyperstructure/fctl/pull/88))
- **host:** Refresh the default sandbox image and remove old ones ([#89](https://github.com/hyperstructure/fctl/pull/89))
- **host:** Make room when the disk runs low ([#93](https://github.com/hyperstructure/fctl/pull/93))

### Fixes

- **agent:** Keep the host's link when a second fctl-agent starts ([#82](https://github.com/hyperstructure/fctl/pull/82))
- Keep fake-claude sessions running while they answer queued messages ([#85](https://github.com/hyperstructure/fctl/pull/85))
- **agent:** Keep sessions up while agents wait for background tasks ([#91](https://github.com/hyperstructure/fctl/pull/91))

### Documentation

- Explain how Apple container sandboxes use CPUs, the clock and disk ([#77](https://github.com/hyperstructure/fctl/pull/77))
- Say how agents in a session show recordings ([#78](https://github.com/hyperstructure/fctl/pull/78))
- Tick the first real-Claude runs in the roadmap ([#81](https://github.com/hyperstructure/fctl/pull/81))

### Other changes

- **web:** Replace Biome's deprecated recommended field with preset ([#83](https://github.com/hyperstructure/fctl/pull/83))
- **agent:** Fix a flaky test of the host socket's lock ([#84](https://github.com/hyperstructure/fctl/pull/84))
- Run one fake-claude session through cargo xtask dev ([#86](https://github.com/hyperstructure/fctl/pull/86))

## 0.5.0 (2026-10-18)

### Features

- Stop idle sessions after ten minutes and resume them for a message ([#67](https://github.com/hyperstructure/fctl/pull/67))
- Show when a session's runner is away or can't reach its agent ([#69](https://github.com/hyperstructure/fctl/pull/69))
- Let agents publish screenshots for pull requests on fctl ([#71](https://github.com/hyperstructure/fctl/pull/71))
- **web:** Turn the 404 and error pages into a stream you can play with ([#72](https://github.com/hyperstructure/fctl/pull/72))
- Drain runners so they take no new sessions ([#74](https://github.com/hyperstructure/fctl/pull/74))
- Ask before fctl host uninstall stops the sessions on a host ([#75](https://github.com/hyperstructure/fctl/pull/75))

### Fixes

- Let fake-claude sessions continue after a usage limit resets ([#64](https://github.com/hyperstructure/fctl/pull/64))
- **host:** Fall back to latest when the sandbox image isn't published ([#62](https://github.com/hyperstructure/fctl/pull/62))
- **web:** Make hover fills visible in the light theme ([#65](https://github.com/hyperstructure/fctl/pull/65))
- **control:** Keep events that newer ones overtook after a reconnect ([#70](https://github.com/hyperstructure/fctl/pull/70))
- Resume a session for messages that come as it stops ([#73](https://github.com/hyperstructure/fctl/pull/73))

### Other changes

- **deps:** Use @hyperstructure/design v0.4.0 ([#68](https://github.com/hyperstructure/fctl/pull/68))

## 0.4.0 (2026-10-18)

### Features

- Notify people when a session waits for them, pauses or fails ([#48](https://github.com/hyperstructure/fctl/pull/48))
- Show Claude plan usage in Settings, on the floor and in the CLI ([#58](https://github.com/hyperstructure/fctl/pull/58))
- **host:** Pull the sandbox image from GHCR instead of building it ([#39](https://github.com/hyperstructure/fctl/pull/39))
- Credit the person who started a session in its commits ([#55](https://github.com/hyperstructure/fctl/pull/55))
- **web:** Replace native selects with an animated Select ([#61](https://github.com/hyperstructure/fctl/pull/61))

### Fixes

- Stop removed browsers coming back and digests replacing each other ([#52](https://github.com/hyperstructure/fctl/pull/52))
- Keep runners online and agents reachable when Docker hangs ([#57](https://github.com/hyperstructure/fctl/pull/57))
- **xtask:** Install worker-build when cargo xtask dev needs it ([#54](https://github.com/hyperstructure/fctl/pull/54))
- **web:** Make destructive actions and errors red instead of pink ([#60](https://github.com/hyperstructure/fctl/pull/60))

### Other changes

- **release:** Build the binaries in parallel and without warnings ([#50](https://github.com/hyperstructure/fctl/pull/50))

## 0.3.0 (2026-10-18)

### Features

- Open Remote Control sessions in the Claude desktop and mobile apps ([#42](https://github.com/hyperstructure/fctl/pull/42))
- **web:** Use hyperstructure's logo and make the app installable ([#44](https://github.com/hyperstructure/fctl/pull/44))
- Add Python 3.15, Rust, Bun and TypeScript to the sandbox image ([#45](https://github.com/hyperstructure/fctl/pull/45))

### Fixes

- **web:** Pad session rows so the hover highlight has room ([#38](https://github.com/hyperstructure/fctl/pull/38))

### Documentation

- Add agent rules for screenshots in pull requests ([#43](https://github.com/hyperstructure/fctl/pull/43))

## 0.2.0 (2026-10-18)

### Features

- Give hosts sandbox limits and schedule sessions by size ([#31](https://github.com/hyperstructure/fctl/pull/31))
- Install fctl in sandboxes and let agents name their sessions ([#33](https://github.com/hyperstructure/fctl/pull/33))
- Turn off claude.ai connectors for a project ([#32](https://github.com/hyperstructure/fctl/pull/32))
- Attach files and screenshots to tasks and messages ([#35](https://github.com/hyperstructure/fctl/pull/35))
- Let projects span several repositories or a whole organization ([#36](https://github.com/hyperstructure/fctl/pull/36))

### Fixes

- **agent:** Leave Claude Code's footer out of pull requests ([#23](https://github.com/hyperstructure/fctl/pull/23))
- **host:** Check the driver before registering a runner ([#24](https://github.com/hyperstructure/fctl/pull/24))
- **cli:** Install bash completions without hiding ~/.profile ([#27](https://github.com/hyperstructure/fctl/pull/27))
- **web:** Show that a session is starting and never start it twice ([#30](https://github.com/hyperstructure/fctl/pull/30))

### Documentation

- Add agent rules for issues and pull requests ([#29](https://github.com/hyperstructure/fctl/pull/29))

### Other changes

- Start session branches untracked so a plain `git push` publishes them ([#14](https://github.com/hyperstructure/fctl/pull/14))
- Release from a workflow, with notes from Conventional Commits ([#21](https://github.com/hyperstructure/fctl/pull/21))
- Check pull request titles in their own workflow ([#25](https://github.com/hyperstructure/fctl/pull/25))

## 0.1.2 (2026-10-17)

### Other changes

- Turn on Google sign-in for app.fctl.sh ([d4a3152](https://github.com/hyperstructure/fctl/commit/d4a3152d65e3ed518470790f0221bbd54f990e55))
- Purge deleted sessions' transcripts; delete expired records hourly ([e7571fc](https://github.com/hyperstructure/fctl/commit/e7571fc100551c48b8330ead03fa2f9eac60662c))
- AGENTS.md: keep fctl.sh's privacy policy in step with the app ([5c7bc51](https://github.com/hyperstructure/fctl/commit/5c7bc5147d752f666ef488cfe94fa6ae8bb9ace7))
- Export your data and delete your account from Settings ([5309ebd](https://github.com/hyperstructure/fctl/commit/5309ebd6cec2a407658c360f0a5893ce382a027a))
- First and last names, and greetings that use all your first names ([9da1b84](https://github.com/hyperstructure/fctl/commit/9da1b842e579a62e4ce15876b664102dcd1871a6))
- Delete a project from its settings and with `fctl projects delete` ([375d54c](https://github.com/hyperstructure/fctl/commit/375d54ca0abf01abcc952c92a2aad1ee95be0b53))
- Remove stopped sandboxes after keep_stopped_hours ([39c5de9](https://github.com/hyperstructure/fctl/commit/39c5de93c1c142cd7174a7260123cdfcfb14f6e7))
- fctl self update, and completions that set themselves up ([b58170a](https://github.com/hyperstructure/fctl/commit/b58170a3445433a84c3ef2a0a3b0c798c83ec89c))

## 0.1.1 (2026-10-17)

### Other changes

- Link the roadmap to its issues; a firmer sign-in card ([74ce9d3](https://github.com/hyperstructure/fctl/commit/74ce9d3c962a92cc831d263889333fa86397da22))
- Record the first five architecture decisions ([b76b749](https://github.com/hyperstructure/fctl/commit/b76b7494fbb1ab4f19dbdbd2a5a69634cdf8ca33))
- Dist: macOS binaries run on macOS 12 and later ([#7](https://github.com/hyperstructure/fctl/pull/7))

## 0.1.0 (2026-10-17)

### Other changes

- Bootstrap the protocol, domain logic and control plane ([f6a60d8](https://github.com/hyperstructure/fctl/commit/f6a60d83793e0bab1c3155c48830ae7de616d438))
- Add fctl-agent, the in-sandbox supervisor, and fake-claude ([df58db4](https://github.com/hyperstructure/fctl/commit/df58db4027b9ef5d88903b9ec107b23176b94d8e))
- Add the host daemon, the fctl CLI and the client library ([48d57b0](https://github.com/hyperstructure/fctl/commit/48d57b0dc946756ac5d588513ec8492adfcb9ca1))
- Web: the fctl web app ([4190e3f](https://github.com/hyperstructure/fctl/commit/4190e3f3751cd24c8b734934fbc0958b25e968bd))
- Web: the brand, and the foundry scene ([630260e](https://github.com/hyperstructure/fctl/commit/630260efb98f4240fa221d01547f358d44163748))
- Add fctl.sh and the docs ([3e0a9e9](https://github.com/hyperstructure/fctl/commit/3e0a9e9d64adcd4e7dbe778a7185f112f656ce36))
- Xtask: dev, check, deploy, secrets, dist and publish ([4235869](https://github.com/hyperstructure/fctl/commit/4235869fed78f0b14a3ae0102fee9454cb9c31eb))
- Roadmap: split the site and the design system into their own repositories ([e98df96](https://github.com/hyperstructure/fctl/commit/e98df960d911cf98a4153f23f258e230c7f0cb49))
- CI: checks, deploys from main, releases from tags ([02820aa](https://github.com/hyperstructure/fctl/commit/02820aa95016d59770d6419f5af14a4210d1a016))
- Split the site and the design system into their own repositories ([bf4a8b0](https://github.com/hyperstructure/fctl/commit/bf4a8b0a208c44f41b68736b304aaf5f34b2bf16))

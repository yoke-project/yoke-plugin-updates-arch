# updates-arch

A Yoke Plugin that says what waits to be installed on Arch Linux — in the repositories and in the AUR —,
the distribution's news, and when a reboot is wanted because the running kernel was replaced. It never
installs anything: upgrading is the person's, in a terminal.

Its id is `com.yoke.updates.arch`, but what it serves is named `updates.*`, without Arch: another Plugin
for another distribution can serve the same questions, streams and commands, with `aur`, `helper` and
`news` left empty, and a client reads it the same way.

| | |
| --- | --- |
| questions | `updates.status` |
| streams | `updates.status`: the same record, at every change |
| commands | `updates.check` |
| occurrences | `updates.available`, `updates.news`, `updates.reboot` |
| needs | `storage:state`: the copy of the sync databases, and what was told of the news |

Every payload is JSON and states `schema`.

## How it looks

As `checkupdates` does: the sync databases are copied into the unit's storage and synced there, with
`fakeroot`, so that the system's own are never synced without an upgrade; `pacman -Qu` against the copy
says what waits. The AUR is asked through `yay` or `paru`, where one is installed (`-Qua`). The news is
Arch's feed, `https://archlinux.org/feeds/news/`. A reboot is wanted when the running kernel's modules are
gone from `/usr/lib/modules`, as they are once a newer kernel replaced it.

The system is looked at a minute and a half after the start, then every `--every` hours (3 by default);
whenever pacman changes what is installed, what waits is compared again without the network. Nothing is
looked at while pacman holds its lock.

## The status

A question and a stream of the same record, with a `sequence`: `count`, the `packages` of the repositories
(`{name, from, to, repo}`), those of the `aur` (null without a helper) and the `helper`, the latest `news`
(`{title, link, at}`, at most 8), the `kernel` running and whether a `reboot` is wanted, the
`last_upgrade` (pacman's log), whether it is `checking` now, when it was `checked_at`, and the `errors` of
the last look.

## Occurrences

`updates.available` (10) when a version waits that did not at the last look, with `count` and `new`;
`updates.news` (30) for every item of the news newer than those told before — the first reading tells
none —, with `title`, `link` and `at`; `updates.reboot` (30) when the running kernel was replaced.

    args: ["--state", "${bind.state}", "--every", "3"]

`cargo run --example look` looks once and prints what it found.

Licensed under the Apache License 2.0.

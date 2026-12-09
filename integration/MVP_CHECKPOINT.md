# MVP release-candidate checkpoint

Progress record for luluthehungrycat/vibix#14, updated after every cycle.
The last section is the next action. Nothing here is merged unless marked.

## Refs (2026-12-09, gate 3 cycle)

The first stack (vibix #16–#25, vibit #4–#5, vish #2–#6, gvibu #7–#12) is **merged** to
every main with merge commits, bottom-up (user request). #15 (roadmap docs) stays open.

| repo  | main     | head used by acceptance | open PRs (draft) |
|-------|----------|-------------------------|------------------|
| vibix | 62163cc  | `claude/pgrp-sigint` c9ba4cb+ (this file), on `claude/boot-irq-race` 1e445ae | #26, #27 (stacked on #26) |
| vibit | bb4382b  | main (pinned)           | — |
| vish  | eab82f2  | e905603 `claude/job-pgrp` (pinned) | #7 |
| gvibu | a01b6f5  | main (pinned)           | — |

Merge order: vibix #26 → vibix #27; vish #7 before the next pinned RC build (pins.json
already names e905603). #26 is independent of gate 3 and safe to merge first.

## Gates

| # | gate | state | evidence |
|---|------|-------|----------|
| 1 | pinned reproducible build | PASS (merged) | `build.py --pinned`: two builds byte-identical (`vibix.elf` 028933f6…, `initramfs.tar` b3f851ff…); pinned kernel passes KVM and TCG acceptance |
| 2 | VBFS rename/move, open-unlink, errors | PASS (merged) | rename (35) + `mv` in tmpfs and VBFS: collisions, directories, invalid moves, EXDEV, persistence over reboot; interrupted-rename image repaired (4 damaged images; negative control fails without the repair); open-unlink probe (`holdopen`; control: free-at-unlink → kernel #GP); full 64-block disk to ENOSPC, partial file exact, recovery, reboot; `echo` write errors fixed; pinned KVM+TCG PASS, 329 commands. Crash-consistency limits documented (ordering, no journal) |
| 3 | terminal/process lifecycle | PASS (unmerged) | process groups (setpgid 36, getpgid 37, TIOCSPGRP/TIOCGPGRP): Ctrl-C kills every stage of 2-/3-/4-stage jobs incl. ones with no tty reader and ones whose first stages already exited, shell survives, no page drift across repeats, kernel heap exact (control: old vish times out); a group with an unreaped (zombie) leader can still be joined (`/bin/pgjoin`; control: `join err group other`, found by review); `$NAME`/`${NAME}`/`$?`, quoting, bad substitution, ambiguous redirect; PATH change → 127 and back; `/bin/fds` probe shows `0 1 2` alone/in pipelines/under redirects (control: no exec close → `0 1 2 3 4`); fault kill + respawn, reap/heap accounting (earlier). Job control deferred with tested safe behaviour (Ctrl-Z ignored, `&` literal, ROADMAP). Boot race fixed (#26): 2/78 TCG boots faulted on main, 0/120 fixed, widened-window control 12/12 vs 0/12. Pinned KVM + TCG PASS, 389 commands |
| 4 | native commands | partial | gvibu: true false echo printenv cat wc head yes rm ls mkdir rmdir mv edit. Missing: cp pwd/env grep tail ps |
| 5 | RC acceptance | not started | — |

## Commands

```sh
python3 integration/build.py --pinned --out <dir>
python3 integration/acceptance.py --accel kvm --kernel <dir>/vibix.elf --log <dir>/serial-kvm.log
python3 integration/acceptance.py --accel tcg --kernel <dir>/vibix.elf --log <dir>/serial-tcg.log
```

## Blockers

None. Tool versions are recorded, not pinned; cargo needs a warm offline cache.

## Next action

Gate 4: native commands cp, pwd/env, grep, tail, ps in GVIBU (ps needs a process-list
interface from the kernel), each with acceptance cases. Then gate 5 (RC acceptance run +
20-minute walkthrough doc).

Performance: a 4 KiB VBFS write costs ~0.1 s under KVM vs much less under TCG (not yet
investigated).

Known limits: the kernel suites pass (`make test` … `test_vibit_rust`, all rc 0;
`test_tty_sigint` passes its six cases while its probe transcript times out at 30 s).
A crafted image can hold a directory cycle that is unreachable from the root; it is kept
as leaked space, never traversed. TIOCSPGRP has no ownership check (one terminal, one
user). PIDs are not reused, so a group id never names an unrelated later process.
Known bugs (ROADMAP): `nanosleep` hangs the whole system (busy-waits for ticks with interrupts
masked) — must be fixed before any `sleep` command; the first run of each new command keeps
80 bytes of kernel heap (repeats are stable). `$UNSET | cat` is a "missing command" parse
error in VISH (bash would run `cat`).

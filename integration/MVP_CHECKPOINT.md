# MVP release-candidate checkpoint

Progress record for luluthehungrycat/vibix#14, updated after every cycle.
The last section is the next action. Nothing here is merged unless marked.

## Refs (2026-12-11, gate 4 cycle)

The first stack (vibix #16–#25, vibit #4–#5, vish #2–#6, gvibu #7–#12) is **merged** to
every main with merge commits, bottom-up (user request). #15 (roadmap docs) stays open.

| repo  | main     | head used by acceptance | open PRs (draft) |
|-------|----------|-------------------------|------------------|
| vibix | 62163cc  | `claude/proc-list` (this file), on `claude/pgrp-sigint` 6d0a617, on `claude/boot-irq-race` 1e445ae | #26, #27 (on #26), gate 4 PR (on #27) |
| vibit | bb4382b  | main (pinned)           | — |
| vish  | eab82f2  | e905603 `claude/job-pgrp` (pinned) | #7 |
| gvibu | a01b6f5  | 49579e1 `claude/gate4-commands` (pinned) | gate 4 PR |

Merge order: vibix #26 → vibix #27 → vibix gate 4 PR; vish #7 and the gvibu gate 4 PR before
the next pinned RC build (pins.json names e905603 and 49579e1). #26 is independent of gates
3–4 and safe to merge first.

## Gates

| # | gate | state | evidence |
|---|------|-------|----------|
| 1 | pinned reproducible build | PASS (merged) | `build.py --pinned`: two builds byte-identical (`vibix.elf` 028933f6…, `initramfs.tar` b3f851ff…); pinned kernel passes KVM and TCG acceptance |
| 2 | VBFS rename/move, open-unlink, errors | PASS (merged) | rename (35) + `mv` in tmpfs and VBFS: collisions, directories, invalid moves, EXDEV, persistence over reboot; interrupted-rename image repaired (4 damaged images; negative control fails without the repair); open-unlink probe (`holdopen`; control: free-at-unlink → kernel #GP); full 64-block disk to ENOSPC, partial file exact, recovery, reboot; `echo` write errors fixed; pinned KVM+TCG PASS, 329 commands. Crash-consistency limits documented (ordering, no journal) |
| 3 | terminal/process lifecycle | PASS (unmerged) | process groups (setpgid 36, getpgid 37, TIOCSPGRP/TIOCGPGRP): Ctrl-C kills every stage of 2-/3-/4-stage jobs incl. ones with no tty reader and ones whose first stages already exited, shell survives, no page drift across repeats, kernel heap exact (control: old vish times out); a group with an unreaped (zombie) leader can still be joined (`/bin/pgjoin`; control: `join err group other`, found by review); `$NAME`/`${NAME}`/`$?`, quoting, bad substitution, ambiguous redirect; PATH change → 127 and back; `/bin/fds` probe shows `0 1 2` alone/in pipelines/under redirects (control: no exec close → `0 1 2 3 4`); fault kill + respawn, reap/heap accounting (earlier). Job control deferred with tested safe behaviour (Ctrl-Z ignored, `&` literal, ROADMAP). Boot race fixed (#26): 2/78 TCG boots faulted on main, 0/120 fixed, widened-window control 12/12 vs 0/12. Pinned KVM + TCG PASS, 389 commands |
| 4 | native commands | PASS (unmerged) | gvibu adds `cp`, `pwd`, `env`, `grep`, `tail`, `ps` (kernel `getprocs` 38; exec names processes; per-mount `st_dev`). Guest cases for each: files, directories, self-copy refused with source intact, devices refused, flags, several files, exit 0/1/2/125, pipes, 300 KB through `tail`; `ps` lists exactly init/idle/vish/ps sorted, `ps \| cat` stages share the first stage's group. Review found 3 bugs (tail newline-cut false error, tail state after read error, cp on devices), fixed; controls on 593260d fail (`last lines exceed 256 KiB`, `File too large`). Boot stub maps 32 MiB (larger initramfs triple-faulted with 4 MiB). `test_tty_sigint` flake (pre-existing, 2/6 on base) fixed: 9/9. Pinned build byte-identical twice (`vibix.elf` 476a8086…, `initramfs.tar` c0b7b356…); pinned KVM + TCG PASS, 456 commands; 7 make suites rc 0 |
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

Gate 5: RC acceptance run on the pinned build + a 20-minute walkthrough document that a
person can follow at the VIBIX prompt (boot, shell, files in /tmp and /data, pipelines,
editor, Ctrl-C, ps, power-off), with each step's expected output taken from acceptance.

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

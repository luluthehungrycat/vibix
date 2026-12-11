# MVP release-candidate checkpoint

Progress record for luluthehungrycat/vibix#14, updated after every cycle.
The last section is the next action. Nothing here is merged unless marked.

## Refs (2026-12-11, review loop round 4)

Reviews: GPT-6.2 Sol (medium) per PR; only in-PR-scope blockers block merging (user rule).
vibix #26 is **merged** (38323a6, round 1 greenlight). Round 1 and 2 blockers on #27, #28, vish#7
and gvibu#13 are fixed (round 3 found one more in gvibu#13, fixed); gvibu#13 greenlit at 204d233 (round 4); round 3 on #27 found two vish launcher issues (fixed in a8417d7: no job without the readiness pipe; a nested shell leading a pipeline is a documented limit, checked by acceptance).

| repo  | main     | head under review | PR |
|-------|----------|-------------------|----|
| vibix | 38323a6  | `claude/pgrp-sigint` 2fca833; `claude/proc-list` (this file) | #27 → main, #28 → #27 |
| vibit | bb4382b  | main (pinned)     | — |
| vish  | eab82f2  | `claude/job-pgrp` 5df26f9 (pinned) | #7 |
| gvibu | a01b6f5  | `claude/gate4-commands` 204d233 (pinned) | #13 |

Merge order: #27 → #28; vish#7 and gvibu#13 with #28.

Deferred (out of scope or agreed nits, for between gates or after gate 5):
- A Ctrl-C that arrives before a later pipeline stage is forked misses that stage (POSIX shells
  share this race; a fix would have the shell check, after forking all stages, whether the
  job's leader already died of SIGINT and signal the group again).
- `cp` leaves a partly written destination when a write fails (full disk), as GNU cp does.
- A terminal VISH leading a pipeline (`vish > /dev/ttyS0 | yes`) gives its own jobs their own groups; the rest of the pipeline ends with Ctrl-C only after it exits (needs process-group membership, e.g. getprocs, to tell apart from a shell started alone).
- gvibu CHANGELOG could state `cp nope/f b/f d` copies `b/f` explicitly (round-4 nit).
- TIOCSPGRP has no ownership check (any process can take the terminal's foreground).
- Known since earlier gates: nanosleep hang, `$UNSET | cat`, 80-byte heap high-water per boot.

## Gates

| # | gate | state | evidence |
|---|------|-------|----------|
| 1 | pinned reproducible build | PASS (merged) | `build.py --pinned`: two builds byte-identical (`vibix.elf` 028933f6…, `initramfs.tar` b3f851ff…); pinned kernel passes KVM and TCG acceptance |
| 2 | VBFS rename/move, open-unlink, errors | PASS (merged) | rename (35) + `mv` in tmpfs and VBFS: collisions, directories, invalid moves, EXDEV, persistence over reboot; interrupted-rename image repaired (4 damaged images; negative control fails without the repair); open-unlink probe (`holdopen`; control: free-at-unlink → kernel #GP); full 64-block disk to ENOSPC, partial file exact, recovery, reboot; `echo` write errors fixed; pinned KVM+TCG PASS, 329 commands. Crash-consistency limits documented (ordering, no journal) |
| 3 | terminal/process lifecycle | PASS (unmerged) | process groups (setpgid 36, getpgid 37, TIOCSPGRP/TIOCGPGRP): Ctrl-C kills every stage of 2-/3-/4-stage jobs incl. ones with no tty reader and ones whose first stages already exited, shell survives, no page drift across repeats, kernel heap exact (control: old vish times out); a group with an unreaped (zombie) leader can still be joined (`/bin/pgjoin`; control: `join err group other`, found by review); `$NAME`/`${NAME}`/`$?`, quoting, bad substitution, ambiguous redirect; PATH change → 127 and back; `/bin/fds` probe shows `0 1 2` alone/in pipelines/under redirects (control: no exec close → `0 1 2 3 4`); fault kill + respawn, reap/heap accounting (earlier). Job control deferred with tested safe behaviour (Ctrl-Z ignored, `&` literal, ROADMAP). Boot race fixed (#26): 2/78 TCG boots faulted on main, 0/120 fixed, widened-window control 12/12 vs 0/12. Pinned KVM + TCG PASS, 389 commands |
| 4 | native commands | PASS (unmerged) | gvibu adds `cp`, `pwd`, `env`, `grep`, `tail`, `ps` (kernel `getprocs` 38; exec names processes; per-mount `st_dev`). Guest cases for each: files, directories, self-copy refused with source intact, devices refused, flags, several files, exit 0/1/2/125, pipes, 300 KB through `tail`; `ps` lists exactly init/idle/vish/ps sorted, `yes \| ps` stages share the first stage's group (an earlier `ps \| cat` check was timing-dependent and was replaced in review round 1). Review found 3 bugs (tail newline-cut false error, tail state after read error, cp on devices), fixed; controls on 593260d fail (`last lines exceed 256 KiB`, `File too large`). Boot stub maps 32 MiB (with the larger initramfs the `lgdt` operand lay past the 4 MiB map and boot triple-faulted). `test_tty_sigint` flake (pre-existing, 2/6 on base) fixed: 9/9. Review round 1 (GPT-6.2 Sol) fixes: cp later-source/just-created/device-destination guards, tail window errors exit 1, linear grep matcher, unsafe brk_buffer, ps write errors; ps checks timing-free (`yes \| ps`); tty read with SIGINT pending returns -EAGAIN; pgjoin ordered by pipes; sibling self-join; vish SIGINT-safe fork handoff and no groups off a terminal. Review round 2: cp copies a later same-name source after an earlier one fails (gvibu 088f1ce; round 3: a failed open still counts, 204d233); tty read blocks under a deferred signal (fixture case `deferred-signal`); vish children restore SIGINT before their group is foreground, and a terminal vish inside a foreground job stays in it (`yes > /dev/null \| vish < /dev/ttyS0`, fails with vish 680627f). Review round 3: no job without the readiness pipe; nested shell leading a pipeline checked (`vish > /dev/ttyS0 \| yes > /dev/null`, exit, Ctrl-C). vish 5df26f9: a first stage killed before making its group no longer leaves the job on a phantom group (widened-window probe: shell died before, survives after). Pinned build byte-identical twice (`vibix.elf` 3a6a448e…, `initramfs.tar` 5ab504ff…); pinned KVM + TCG PASS, 488 commands; 7 make suites rc 0 (test_tty_sigint 3/3) |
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

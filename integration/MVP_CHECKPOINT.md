# MVP release-candidate checkpoint

Progress record for luluthehungrycat/vibix#14, updated after every cycle.
The last section is the next action. Nothing here is merged unless marked.

## Refs (2026-12-09)

| repo  | default branch | stack head used by acceptance | open PRs (draft) |
|-------|----------------|-------------------------------|------------------|
| vibix | main f3c5674   | `claude/vbfs-rename` b00da4c+ (this file) | #16–#24 |
| vibit | main 823efe3   | fefff506 `claude/untrack-build-outputs` | #4, #5 |
| vish  | main 9ccad85   | b2522ea2 `claude/prompt-after-raw` | #2–#6 |
| gvibu | main 6eb084f   | 2d367af8 `claude/mv`           | #7–#12 |

Merge order: each repo's PRs in number order; vibix #N needs the sibling PRs listed in
its body merged (or at least fetched) first. #15 (roadmap) is independent and merges
cleanly with the stack.

## Gates

| # | gate | state | evidence |
|---|------|-------|----------|
| 1 | pinned reproducible build | PASS (unmerged) | `build.py --pinned`: two builds byte-identical (`vibix.elf` 028933f6…, `initramfs.tar` b3f851ff…); pinned kernel passes KVM and TCG acceptance |
| 2 | VBFS rename/move, open-unlink, errors | PASS (unmerged) | rename (35) + `mv` in tmpfs and VBFS: collisions, directories, invalid moves, EXDEV, persistence over reboot; interrupted-rename image repaired (4 damaged images; negative control fails without the repair); open-unlink probe (`holdopen`; control: free-at-unlink → kernel #GP); full 64-block disk to ENOSPC, partial file exact, recovery, reboot; `echo` write errors fixed; pinned KVM+TCG PASS, 329 commands. Crash-consistency limits documented (ordering, no journal) |
| 3 | terminal/process lifecycle | partial | Ctrl-C to tty reader, fault kill + respawn, reap accounting, heap drift check. Missing: process-group Ctrl-C for pipelines, PATH, quoting tests, job control decision |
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

Gate 3: process-group Ctrl-C for pipelines (today SIGINT reaches only the blocked tty
reader), then PATH/quoting tests and the job-control decision.

Performance: a 4 KiB VBFS write costs ~0.1 s under KVM vs much less under TCG (not yet
investigated).

Known limits: the kernel suites pass (`make test` … `test_vibit_rust`, all rc 0;
`test_tty_sigint` passes its six cases while its probe transcript times out at 30 s).
A crafted image can hold a directory cycle that is unreachable from the root; it is kept
as leaked space, never traversed.

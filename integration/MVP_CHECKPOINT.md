# MVP release-candidate checkpoint

Progress record for luluthehungrycat/vibix#14, updated after every cycle.
The last section is the next action. Nothing here is merged unless marked.

## Refs (2026-12-09)

| repo  | default branch | stack head used by acceptance | open PRs (draft) |
|-------|----------------|-------------------------------|------------------|
| vibix | main f3c5674   | `claude/mvp-rc` (this file)   | #16–#22, #23 (this) |
| vibit | main 823efe3   | fefff506 `claude/untrack-build-outputs` | #4, #5 |
| vish  | main 9ccad85   | b2522ea2 `claude/prompt-after-raw` | #2–#6 |
| gvibu | main 6eb084f   | e4f8a419 `claude/edit`         | #7–#11 |

Merge order: each repo's PRs in number order; vibix #N needs the sibling PRs listed in
its body merged (or at least fetched) first. #15 (roadmap) is independent and merges
cleanly with the stack.

## Gates

| # | gate | state | evidence |
|---|------|-------|----------|
| 1 | pinned reproducible build | PASS (unmerged) | `build.py --pinned`: two builds byte-identical (`vibix.elf` 028933f6…, `initramfs.tar` b3f851ff…); pinned kernel passes KVM and TCG acceptance |
| 2 | VBFS rename/move, open-unlink, errors | partial | create/write/read/unlink/mkdir/rmdir, persistence over 3 boots, mount check with 3 damaged images. Missing: rename, ENOSPC test, open-unlink test |
| 3 | terminal/process lifecycle | partial | Ctrl-C to tty reader, fault kill + respawn, reap accounting, heap drift check. Missing: process-group Ctrl-C for pipelines, PATH, quoting tests, job control decision |
| 4 | native commands | partial | gvibu: true false echo printenv cat wc head yes rm ls mkdir rmdir edit. Missing: mv cp pwd/env grep tail ps |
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

Gate 2: `rename` syscall in the kernel (tmpfs and VBFS, same-filesystem only, EXDEV
otherwise), `mv` in gvibu, acceptance cases for collisions, directories, invalid moves,
persistence over reboot; then ENOSPC and open-unlink tests.

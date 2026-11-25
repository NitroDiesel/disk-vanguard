# Notes for coding agents

Start with [docs/PROGRESS.md](docs/PROGRESS.md). It records what is done, what has been verified and how, what is
still open, and the ground rules. Update it before you finish a session.

- Safety model: [docs/SAFETY.md](docs/SAFETY.md). Never weaken default-deny.
- Never write to, or send state-changing commands to, a real drive without the owner's consent in the current session.
- `unsafe` only in `dv-win`, `dv-linux` and `preos/dv-uefi`.
- No real serial numbers anywhere in the repo.
- Verify with `bash ci/check.sh`. Commit and push only when asked.

# Shamir server archive

The archive contains the server executable, MIT and Apache-2.0 licenses, `THIRD-PARTY-LICENSES`, `VERIFY.md`, four configuration profiles, and this README. Linux archives also include `shamir-db.service`; macOS and Windows archives do not.

## What it needs

- Linux: x86_64 with glibc 2.39 or newer (Ubuntu 24.04, Debian 13; `ldd --version` shows yours). On an older system build the server from source or use the Docker image recipe `deploy/Dockerfile` of the repository.
- macOS: Apple Silicon. The program is not notarized: after a download with a browser macOS blocks it. Verify the archive as `VERIFY.md` says, then run `xattr -d com.apple.quarantine shamir-server` in the extracted directory.
- Windows: x64. No other runtime has to be installed.

## Choose a profile

- `server.small.example.ktav`: 1–2 GiB host (about 1.5 GiB budget); 64 MiB Argon2 memory × 6 concurrent KDFs, approximately 384 MiB matrix memory.
- `server.example.ktav`: 2–4 GiB host (about 3 GiB budget); 128 MiB × 6, approximately 768 MiB.
- `server.medium.example.ktav`: 4–8 GiB host (about 6 GiB budget); 128 MiB × 12, approximately 1.5 GiB.
- `server.large.example.ktav`: opt-in for hosts with at least 32 GiB; 128 MiB × 64, approximately 8 GiB.

These are Argon2 matrix estimates only, not total process-memory limits. See each profile's comments and adjust settings, data paths, listener addresses, and security policy for your deployment. The documents and source files the profiles name are in the repository at the tag of the release: <https://github.com/shamir-db/shamir-db>.

## Start directly

Extract the archive into a new, empty directory, copy the selected profile to `server.ktav`, edit its paths and addresses, then run from the extracted directory:

```sh
cp server.example.ktav server.ktav
./shamir-server --config server.ktav
```

On Windows, run `./shamir-server.exe --config server.ktav` from the extracted folder in PowerShell. Keep the data directory private and backed up. Check `/healthz` and `/readyz` at the configured observability address before directing clients to the server. Stop the server with Ctrl+C (on Linux and macOS SIGTERM works too) and allow up to 180 seconds; on Windows closing the window ends it without an orderly stop.

## Install as a Linux systemd service

Run as an administrator and adjust the extracted directory and selected profile paths as needed:

```sh
sudo useradd --system --user-group --no-create-home shamir
sudo install -d -o root -g root -m 0755 /etc/shamir
sudo install -d -o shamir -g shamir -m 0700 /var/lib/shamir-db
sudo install -d -o shamir -g shamir -m 0750 /var/log/shamir-db
sudo install -o root -g root -m 0755 shamir-server /usr/local/bin/shamir-server
sudo install -o root -g root -m 0644 server.example.ktav /etc/shamir/server.ktav
sudo install -o root -g root -m 0644 shamir-db.service /etc/systemd/system/shamir-db.service
# Now edit /etc/shamir/server.ktav: addresses, listeners, browser origins.
sudo systemctl daemon-reload
sudo systemctl enable --now shamir-db
sudo systemctl status shamir-db
```

The unit limits the memory of the service to 4 GiB: for the medium and large profiles raise `MemoryMax` with `sudo systemctl edit shamir-db`. The service uses `/var/lib/shamir-db` (mode 0700), `/var/log/shamir-db`, user/group `shamir`, and a 180-second stop timeout. Verify with `curl -fsS http://127.0.0.1:9090/healthz` and `curl -fsS http://127.0.0.1:9090/readyz` when the selected profile's observability address is the default loopback address.

## First login

The first start writes a one-time token for the first superuser to a file and logs the path of that file, never the token. The systemd unit puts it at `/run/shamir/bootstrap_token.txt`; a direct start writes `bootstrap_token.txt` into the data directory unless `--bootstrap-token-path` names another place. The token works for one login and expires after 24 hours: in that same session set the password of the account or enroll a key. If the token is lost, stop the server and run `sudo shamir-server --config /etc/shamir/server.ktav recover-superuser --user admin`; after a direct start use `sudo ./shamir-server --config server.ktav …`, on Windows `./shamir-server.exe` in a PowerShell opened as administrator.

Use `VERIFY.md` from a trusted release tag to verify downloaded archives before running them.

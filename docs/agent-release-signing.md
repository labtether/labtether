# How agent releases are signed

An agent replaces its own program only with one that LabTether signed. The
public keys are built into the agent. The Hub passes files on and cannot make a
device run anything else, and neither can a proxy or someone who took over the
Hub.

## What is signed

A release holds, next to the archives for people:

- the agent programs, such as `labtether-agent-rs-3.0.1-linux-amd64`, and the
  helpers for Remote View, such as `labtether-screen-helper-3.0.1-linux-amd64`,
  and the apps, such as `labtether-agent-app-3.0.1-linux-amd64`; the installers
  download the same files. The app of macOS is a folder, so it is packed:
  `labtether-agent-app-3.0.1-macos-universal.tar.gz`
- `agent-manifest.json`: the version and, for each program, its kind (`agent`,
  `screen-helper` or `app`), system, processor, name, size and SHA-256
- `agent-manifest.json.sig`: the signatures on that list, one per key

An agent takes a program when all of these are true:

- one of its built-in keys signed the list
- the list has the version it was asked for
- that version is newer than the one that runs; only `labtether-agent-rs update
  --allow-older`, typed on the device, goes back
- the program is for its system and processor and has the size and SHA-256 from
  the list

A device that has the helper or the app takes all its programs or none. The agent
checks them in the same way, replaces them together with itself and puts them back
together with itself. Without a helper or an app for its system and processor in
the list there is no update for a device that has one. A device without the helper
or the app does not get it.

The app is looked for in one place: beside the agent, and on macOS
`/Applications/LabTether Agent.app`. Apple's signature covers that whole folder,
so the agent never writes into it. It unpacks the new one in its own folder and
lets the two change places in one step. Files of a Linux package stay as they are:
the package starts the app beside the agent when there is one.

The rules are in `rust/crates/release-trust` and `rust/crates/agent/update`.

## Changing the list

Agents stay installed for years and read the lists of later releases. An agent
leaves out every entry whose `kind`, `system` or `arch` it does not know, and
every field that it does not know. So a later release can list more programs and
say more about them, and older agents still update. An entry that an agent does
know has to be complete and right, or the agent refuses the whole list.

A change that an older agent must not overlook gets a new number in `schema`.
Agents refuse a list with a number that they do not know, so the devices need a
release in between that knows both.

## Before the first signed release

This is the owner's part. It needs `cargo`, and `gh` signed in as an
administrator of the repository:

```bash
scripts/release/new-agent-key.sh
```

The script makes the GitHub environment `agent-release-signing`, limits it to
the branch `main`, puts the private key into its secret `AGENT_RELEASE_KEY_1`
and adds the public key to `rust/crates/release-trust/trusted-keys.txt`. The
private key is not shown and not saved on the computer. Commit the changed file
through a pull request.

Until then every agent refuses updates and says that it has no LabTether release
key. The Hub then asks no server for a release. `rc.yml` does not start a signed
release, because its agents could never update themselves.

Run the script a second time before the first release to have a spare. Both keys
then sign every release, and losing one of them changes nothing for the devices.

## In the release workflow

`rc.yml` builds the key tool at its start, in a job of its own. After the
smoke tests it calls `rc-agent.yml` with the SHA-256 of that tool:

1. `agent-programs` copies the agents and helpers of this run, after Apple and
   Certum signed theirs, and writes the list. It cannot read a key.
2. `sign-agent` runs only with `sign`, only from `main` and only in the
   environment `agent-release-signing`. It checks the SHA-256 of the list and of
   the key tool against the jobs that made them and gives the tool the keys on
   stdin. No program of the release runs there.

The tool refuses to sign when the list does not match the programs, when a key
is not in `trusted-keys.txt`, or when an agent was built without that key.

The programs, the list and the signature are part of the sealed candidate.
`promote.yml` checks the signature again and builds nothing.

## Replacing a key

An agent accepts a release that any one of its keys signed. Up to eight keys fit
into it; the release workflow signs with two.

1. Run `scripts/release/new-agent-key.sh`. The new key takes the free place next
   to the old one. Merge the changed `trusted-keys.txt`.
2. Make releases as usual. Both keys sign them. An agent that knows only the old
   key takes such a release and knows both afterwards.
3. Wait until the devices run one of those releases. The Hub shows the version
   of each device.
4. Remove the old line from `trusted-keys.txt`, and delete its secret:
   `gh secret delete AGENT_RELEASE_KEY_1 --repo labtether/labtether --env agent-release-signing`

A device that skipped all releases with both keys says that the release is not
signed with a key it knows. Run the installer once on that device.

**A lost private key** harms nobody. Replace it with the other key's help as
above. Without another key every device needs the installer once.

**A stolen private key** signs what agents accept, but only a Hub that a device
is connected to can offer it. Delete the secret, make a new key, and take the
stolen line out of `trusted-keys.txt` in the same release. Agents keep trusting
the stolen key until they have that release, so say it publicly, and name the
version.

## Post-quantum signatures

Each key is a pair, Ed25519 and ML-DSA-65 (FIPS 204), and both signatures must
be right. Ed25519 has been tested in practice for longer. ML-DSA-65 also holds
against a quantum computer. Agents stay installed for years, and an agent that
trusts only Ed25519 could be given a forged update once such a computer exists.

The cost: 1952 bytes per public key and 3309 bytes per signature. The code for
both comes from `aws-lc-rs`, which the agent already uses for TLS.

## 2.0 agents

The Go agent of 2.0 trusts another key and has other file names. It does not
update itself to version 3. Run the installer on each device.

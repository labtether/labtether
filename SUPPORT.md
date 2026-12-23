# Support

How to get help with LabTether, and what to put in a report.

## Before you report

1. Read [Set up LabTether](rust/docs/set-up-labtether.md#when-it-does-not-connect)
   or the [docs](https://labtether.com/docs/troubleshooting/quick-diagnostics).
2. Look in [known issues](KNOWN_ISSUES.md).
3. A security problem does not go into a public report. Follow
   [SECURITY.md](SECURITY.md).

## Where

- **Bugs:** [GitHub issues](https://github.com/labtether/labtether/issues)
- **Questions:** [GitHub Discussions](https://github.com/labtether/labtether/discussions)
- **Security:** [report privately](https://github.com/labtether/labtether/security/advisories/new)

## What to include

- LabTether version or commit
- What it runs on: Docker Compose, the Home Assistant add-on or another way
- Which part: Hub, browser, desktop app, agent, CLI, iOS app or Home Assistant
  integration
- Operating system and processor, and the browser version if it matters
- The steps, what you expected and what happened
- For a connection: which kind, and whether testing it, reading from it or an
  action failed

Useful output for v3, with secrets removed:

```bash
# On the Hub, in the folder with the compose file
docker compose ps
docker compose logs --tail=200 labtether-hub-rs

# On a device
labtether-agent-rs status

# With the CLI
labtether-cli-rs v3 health
```

## Remove before you share

- API keys, API tokens, agent tokens and enrollment tokens
- passwords and private keys
- `encryption.key`, `.env` and backup files
- cookies and `Authorization` headers

See also the [privacy policy](PRIVACY.md).

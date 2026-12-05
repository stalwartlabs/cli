<p align="center">
    <a href="https://stalw.art">
    <img src="./img/logo-red.svg" height="150">
    </a>
</p>

<h3 align="center">
  Stalwart CLI
</h3>

<br>

<p align="center">
  <a href="https://github.com/stalwartlabs/cli/actions/workflows/release.yml"><img src="https://img.shields.io/github/actions/workflow/status/stalwartlabs/cli/release.yml?style=flat-square" alt="continuous integration"></a>
  &nbsp;
  <a href="https://www.gnu.org/licenses/agpl-3.0"><img src="https://img.shields.io/badge/License-AGPL_v3-blue.svg?label=license&style=flat-square" alt="License: AGPL v3"></a>
  &nbsp;
  <a href="https://stalw.art/docs/install/get-started"><img src="https://img.shields.io/badge/read_the-docs-red?style=flat-square" alt="Documentation"></a>
</p>
<p align="center">
  <a href="https://mastodon.social/@stalwartlabs"><img src="https://img.shields.io/mastodon/follow/109929667531941122?style=flat-square&logo=mastodon&color=%236364ff&label=Follow%20on%20Mastodon" alt="Mastodon"></a>
  &nbsp;
  <a href="https://twitter.com/stalwartlabs"><img src="https://img.shields.io/twitter/follow/stalwartlabs?style=flat-square&logo=x&label=Follow%20on%20Twitter" alt="Twitter"></a>
</p>
<p align="center">
  <a href="https://discord.com/servers/stalwart-923615863037390889"><img src="https://img.shields.io/discord/923615863037390889?label=Join%20Discord&logo=discord&style=flat-square" alt="Discord"></a>
  &nbsp;
  <a href="https://www.reddit.com/r/stalwartlabs/"><img src="https://img.shields.io/reddit/subreddit-subscribers/stalwartlabs?label=Join%20%2Fr%2Fstalwartlabs&logo=reddit&style=flat-square" alt="Reddit"></a>
</p>


A schema-driven command line tool and interactive console for administering [Stalwart Mail and Collaboration Server](https://stalw.art) over its JMAP API.

The tool fetches the server's schema on first use and derives every command, validation rule, form and rendered view from it. The same binary works against any compatible Stalwart deployment without recompilation.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./img/dashboard-dark.png">
    <img src="./img/dashboard-light.png" alt="The Stalwart interactive console showing the Overview dashboard">
  </picture>
</p>

## Overview

| | |
|---|---|
| `stalwart-cli` / `tui` | Open the interactive console: browse and edit every object, watch the dashboard, follow live traces, run actions, apply plans. |
| `describe` | Inspect objects, fields, enums, filters, and sort options exposed by the server. |
| `get` / `query` | Fetch a single object or list / filter many. |
| `create` / `update` / `delete` | Single-object mutations. |
| `apply` | Apply an NDJSON plan of creates, updates, upserts, reconciles, and destroys (intended for Ansible, Terraform, NixOS, Pulumi, and CI/CD pipelines). |
| `snapshot` | Export live server state as an `apply`-ready plan. Useful for backups, cross-environment promotion, and round-trip disaster-recovery rehearsals. |
| `logout` | Revoke and forget the stored sign-in for a server. |

Command output is human-friendly by default (sectioned, with colour when the stream is a terminal) and switches to compact JSON or NDJSON with `--json`.

## Install

```sh
# macOS / Linux
curl --proto '=https' --tlsv1.2 -LsSf \
  https://github.com/stalwartlabs/cli/releases/latest/download/stalwart-cli-installer.sh | sh

# Homebrew
brew install stalwartlabs/tap/stalwart-cli

# Windows
powershell -ExecutionPolicy Bypass -c "irm https://github.com/stalwartlabs/cli/releases/latest/download/stalwart-cli-installer.ps1 | iex"

# npm
npm install -g stalwart-cli

# From source
cargo install --path .
```

A signed `.msi` is also published with each release.

### Docker

A multi-arch image (`linux/amd64`, `linux/arm64`) is published with every release to both registries:

```sh
docker run --rm ghcr.io/stalwartlabs/cli --help
docker run --rm stalwartlabs/cli --help

docker run --rm \
  -e STALWART_URL=https://mail.example.com \
  -e STALWART_TOKEN \
  ghcr.io/stalwartlabs/cli query Account --fields id,name
```

Tags track releases (`:2.0.0`, `:2.0`, `:latest`). Images are signed with cosign and carry build-provenance attestations.

`apply --file` and `snapshot --output` need a mounted working directory, and a persistent schema cache avoids a re-fetch on every run:

```sh
docker run --rm \
  -v "$PWD:/work" -w /work \
  -v stalwart-cli-cache:/home/nonroot/.cache \
  -e STALWART_URL -e STALWART_TOKEN \
  ghcr.io/stalwartlabs/cli apply --file plan.ndjson
```

The interactive console needs a terminal (`-it`), and a volume at `/home/nonroot/.local/share` keeps the device sign-in across runs:

```sh
docker run --rm -it \
  -v stalwart-cli-cache:/home/nonroot/.cache \
  -v stalwart-cli-data:/home/nonroot/.local/share \
  -e STALWART_URL \
  ghcr.io/stalwartlabs/cli
```

## Interactive console

Run `stalwart-cli` without arguments in a terminal (or `stalwart-cli tui`) to open a full-screen console with the same navigation, forms and dashboards as the web administration interface:

- Browse, filter, sort and edit any object, with field help and a review of every change before it is saved.
- Mark objects and act on them in bulk: delete, or run the bulk actions the schema defines.
- Jump to any view, object or setting with `:`, and see the keys of every screen with `?`.
- Watch the dashboard, follow live tracing, run delivery tests and server actions.
- Apply plans and take snapshots without leaving the console.
- Four colour themes (`--theme dark|light|ansi16|mono`, `Ctrl+T` to cycle).

```sh
stalwart-cli --url https://mail.example.com
```

## Quick start

There are three ways to authenticate. At a terminal, the OAuth device sign-in is the default when no credential is given and the server supports it: the CLI prints a code to approve in a browser, then stores a session that later commands reuse.

```sh
export STALWART_URL=https://mail.example.com

# Device sign-in (stored and refreshed automatically; `stalwart-cli logout` to forget it)
stalwart-cli describe

# API key, for scripts and CI
export STALWART_TOKEN='API_<key>'

# Or user and password
export STALWART_USER=admin
export STALWART_PASSWORD='changeme'
```

Common commands:

```sh
stalwart-cli describe                       # list every available object
stalwart-cli describe domain                # full schema for one object
stalwart-cli query domain                   # default columns
stalwart-cli get domain <id>                # full object
stalwart-cli create domain --field name=example.com --field isEnabled=true
stalwart-cli update domain <id> --field description='Primary'
stalwart-cli delete domain --ids <id>
stalwart-cli apply --file plan.ndjson       # bulk apply
stalwart-cli snapshot Tenant Domain --output backup.ndjson   # export state as an apply plan
```

## Documentation

Full documentation, including the interactive console, sign-in options, the plan file format, and integration guides for Ansible / Terraform / NixOS / Pulumi / CI:

**[stalw.art/docs/management/cli](https://stalw.art/docs/management/cli/)**

## License

This project is dual-licensed under the **GNU Affero General Public License v3.0** (AGPL-3.0; as published by the Free Software Foundation) OR the **Stalwart Enterprise License 3.0 (SELv3)**:

- The [GNU Affero General Public License v3.0](./LICENSES/AGPL-3.0-only.txt) is a free software license that ensures your freedom to use, modify, and distribute the software, with the condition that any modified versions of the software must also be distributed under the same license. 
- The [Stalwart Enterprise License 3.0 (SELv3)](https://stalw.art/legal/license) is a proprietary license designed for commercial use. It offers additional features and greater flexibility for businesses that do not wish to comply with the AGPL-3.0 license requirements. 

Each file in this project contains a license notice at the top, indicating the applicable license(s). The license notice follows the [REUSE guidelines](https://reuse.software/) to ensure clarity and consistency. The full text of each license is available in the [LICENSES](./LICENSES/) directory.

## Copyright

Copyright (C) 2020, Stalwart Labs LLC

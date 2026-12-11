# Repository instructions

## Production architecture

- Windows is the sole supported platform. Desktop UI uses Rust and GPUI. The supervisor, core engine, and native Roblox bootstrapper use Rust.
- Windows integration uses `windows-sys`, async execution uses Tokio, and networking uses Reqwest.
- Inno Setup builds the installer. Build and test tooling uses Rust, Python, and PowerShell. GitHub Actions runs CI/CD.
- Linux support and the former Uno, WinUI, C#, and .NET desktop implementations are discontinued. Reintroducing them requires explicit owner authorization. Use Git history for historical implementations and current source for architecture decisions.

## Before starting a new feature

1. Inspect `git status --short`, `git diff`, and `git diff --cached` to understand existing changes before editing.
2. Require a clean worktree, including the index and untracked files. Preserve existing work with a commit, a recoverable stash, or a clean worktree; never discard user changes to satisfy this rule.
3. Run `git fetch origin` and inspect `git branch -vv`. Compare the working branch with its upstream and the intended base, normally `origin/main`; local tracking refs alone do not prove freshness.
4. Update the local working and base branches against their corresponding origin branches before implementation. Fast-forward where possible; preserve local commits when resolving divergence, finish conflicts, and run relevant checks.
5. Recheck the diff against the updated base for fixes or features already shipped, then confirm a clean worktree before adding the feature. If fetching fails, report that freshness remains unverified before proceeding.

## Versioning and releases

Use MAJOR.MINOR.PATCH for published stable releases. Apply these rules to all future releases:

- New feature: increment MINOR and reset PATCH to zero. For example, 0.1.3 becomes 0.2.0; generally M.X.Y becomes M.(X+1).0.
- Bug fixes: increment PATCH. For example, 0.1.2 becomes 0.1.3; generally M.X.Y becomes M.X.(Y+1).
- A deliberately huge product milestone or breaking change: increment MAJOR and reset MINOR and PATCH to zero. For example, 0.4.7 becomes 1.0.0, and 1.4.7 becomes 2.0.0. N means the next major version, not an arbitrary number.
- A release containing both features and fixes uses the feature increment. A major milestone takes precedence over both.
- Bump once per release, not once per commit or individual fix. Respect an explicitly requested release version.
- Anchor the next release to the latest published stable GitHub release, not local preview builds. Verify the latest stable before selecting a new target. For example, stable 1.3.0 plus small new features targets 1.4.0.
- Builds intended only for local development use MAJOR.MINOR.PATCH-dev.<12 random hexadecimal digits>, for example 1.4.0-dev.a1b2c3d4e5f6. Generate a fresh identity per local build/package, even at the same commit or with uncommitted changes. Keep the upcoming numeric target fixed across local iterations; the suffix is an opaque identity, not a chronological ordering.
- Use scripts/prepare-release.py KIND to select a development target from GitHub latest stable (or an explicitly verified --base for offline work). scripts/build.ps1 and scripts/package.ps1 stamp a fresh development identity by default. Direct Cargo or desktop builds reuse the current identity; run scripts/versioning.py before a new local build. Use -UseCurrentVersion for nested builds, tests, and CI to keep all outputs consistent.
- Only prepare a plain stable version for an intentionally requested GitHub release: scripts/prepare-release.py KIND --stable, then package with -UseCurrentVersion. Publishing scripts must reject development identities. The final stable version of the same numeric target must be offered as an update to its development builds.
- Before performing an actual stable release (`--stable`), verify that `CHANGELOG.md`, `desktop/CHANGELOG.txt`, and `docs/RELEASE-MAJOR.MINOR.PATCH.md` already mark the target version as released with its release date (`YYYY-MM-DD`) and no longer label it `Unreleased` or `Upcoming`. Keep upcoming `-dev.<12 hex>` targets labeled `Unreleased` / `Upcoming` and never describe an unpublished version as publicly released before publication is confirmed.
- Release notes describe net user-visible changes compared with the latest published stable release. Omit intermediate development iterations, fixes to features that have never shipped, incidental cosmetic adjustments, and capabilities already present in the stable baseline.
- Consolidate all unpublished iterations under docs/RELEASE-MAJOR.MINOR.PATCH.md and one upcoming entry in both changelogs. Do not create release-note files per random identity or present local iterations as separate stable releases. Preserve already published release history and artifacts.
- Do not replace already-released artifacts with changed contents under the same version; release the change with a new version.
- Keep Cargo.toml, the root package entry in Cargo.lock, README, release notes, and artifact filenames consistent. Runtime version strings should derive from CARGO_PKG_VERSION.
- Development runtime strings, desktop informational versions, installer labels, source archives and artifact filenames must carry the full suffix. Windows numeric file/assembly metadata uses the numeric core. Release notes use the numeric target and clearly mark it upcoming until published.
- Run required checks, package the Windows executable with WebView2Loader.dll and license notices, include corresponding source and AGENTS.md, and generate SHA256 checksums.

This is the project's release convention. It is inspired by Semantic Versioning; a large milestone alone is not necessarily a breaking API change under strict SemVer.

## Documentation and changelog style

- Keep README and docs concise. Use short sections, numbered steps for workflows, and bullets for independent facts.
- Limit prose paragraphs to three short sentences (about 60 words). Split longer explanations; remove repetition and filler.
- Preserve required commands, API contracts, prerequisites, security constraints, and known limitations when shortening.
- Write changelog bullets as one short sentence per user-visible change; aim for 25 words or fewer. State the action and user impact.
- Keep versions newest first, retain release dates/status, and use Added, Changed, or Fixed only when needed. Mark the upcoming release Unreleased/Upcoming.
- Describe net changes since the latest published stable. Omit local iterations, commit narratives, implementation details, test logs, and fixes to unshipped features.
- Keep CHANGELOG.md and desktop/CHANGELOG.txt aligned. Put detailed setup and validation in linked docs instead of repeating them in release history.
- Shorten historical wording without dropping released changes, version entries, dates, or compatibility limits. Never modify published release artifacts.

## Public disclosure and private research policy

The project may use external references, research tools, third-party applications, and private interoperability testing where authorized and legally permitted. Keep internal research and testing materials out of the public repository and published artifacts.

### Private research and testing

The following activities remain permitted within their authorized scope:

- Third-party application research and reference architecture analysis.
- Reverse engineering where legally permitted.
- Comparative, compatibility, and interoperability testing.
- Private performance comparisons and private diagnostic workflows.

Keep internal evidence from these activities in authorized private storage outside the public repository.

### Public disclosure restrictions

Do not include unnecessary internal research or testing details in:

- Source code, comments, documentation, test fixtures, and test names.
- Commit messages, branch names, and pull request titles, descriptions, or comments.
- Issues, discussions, CI logs, diagnostics, and GitHub Actions artifacts.
- Release notes, installers, portable packages, corresponding source archives, screenshots, media, and public website content.

Restricted material includes internal research reports, comparison tables, reverse engineering outputs, private tool configurations, analysis evidence, unpublished product plans, machine-specific data, and unnecessary identification of external research or testing targets. Use neutral, technically accurate terminology in public documentation and synthetic test fixtures where application-specific names are unnecessary.

### Required exceptions

Do not remove or conceal:

- Legally required copyright notices, license texts, and required upstream attribution.
- Material implementation provenance and required corresponding source.
- Legitimate security disclosures, genuine compatibility requirements, and substantive engineering history.
- Dependencies, frameworks, and official integrations necessary to document or build the project.

GPUI references remain permitted. Never misrepresent third-party-derived work as independently developed, and never use obfuscation or artificial renaming solely to evade disclosure checks.

### Evidence handling

- Keep private investigation reports, raw testing evidence, screenshots, reverse engineering outputs, and comparative research outside the public working tree.
- Use synthetic fixtures for public automated regression tests whenever practical.
- Private testing may use actual third-party applications, while raw evidence and unnecessary application-specific details remain private.
- Public verification summaries may describe tested behavior, coverage, failures, and limitations without exposing unrelated private research details.
- Never suppress material test failures or fabricate passing results.

### Mandatory pre-publication review

Before committing, pushing, opening a PR, uploading artifacts, or publishing a release:

1. Review the complete staged diff, newly added files, and public metadata.
2. Run `python scripts/public_source.py --include-untracked --show-locations` and the secret/release checks in [Development](docs/DEVELOPMENT.md).
3. Inspect package inputs and generated outputs; CI checks source content and packaging checks the release ZIPs.
4. Confirm that private evidence is excluded and required licensing and attribution remain intact.

If uncertain whether information belongs in the public repository, keep the underlying private material out of publication and obtain owner approval before disclosing it, subject to mandatory legal and security disclosure obligations. Do not embed a confidential list of research targets in public policy or disclosure checks.

## Roblox integration constraint

Read-only inspection of Roblox process memory is permitted. Do not write to or modify Roblox process memory, inject code or DLLs, patch executables or shipped binaries/scripts/meshes, modify gameplay, circumvent anti-cheat or integrity checks, or use executors. Opt-in cosmetic asset overrides strictly within the allowlisted Roblox `content/` paths (mouse and Shift Lock cursors, fonts and font-family manifests, `TwemojiMozilla.ttf` emoji font, and cosmetic character/death sounds) are permitted by repository-owner policy with original-file backup and clean restoration; owner authorization is distinct from official Roblox authorization and does not guarantee immunity from Roblox moderation or anti-cheat enforcement. Authenticated Roblox requests, the installed launch protocol, Windows process metadata and exit handles, and existing log files may also be used. Never expose session cookies, tickets, or authenticated launch URLs in diagnostics.

# Scoped Atomic Commit Convention

Every manually authored source/history commit in the RoLauncher repository MUST use a single-line subject in this format:

```text
<type>(<scope>): <short message>
```

Only the following types are approved:

| Approved type | Intended change | Example |
|---|---|---|
| `feat` | New application or API behavior | `feat(approvals): add approval decision validation` |
| `fix` | Defect correction, including regressions and hotfixes | `fix(workflow): prevent duplicate transitions` |
| `docs` | Documentation or contract wording | `docs(api): clarify health response contract` |
| `chore` | Dependencies and general non-feature maintenance | `chore(deps): update dependency lockfile` |
| `refactor` | Behavior-preserving internal restructuring | `refactor(api): extract error response mapping` |
| `test` | Tests without changing product behavior | `test(database): cover unsafe target rejection` |
| `perf` | Performance optimization without intended behavior change | `perf(requests): reduce list query overhead` |
| `ci` | CI/CD pipelines and automation configuration | `ci(pipeline): add contract validation gate` |
| `revert` | Revert a prior commit or bounded change | `revert(api): undo unsafe response caching` |

**Commit boundaries (mandatory):**

1. **No bulk commits:** split unrelated changes by purpose and scope. Do not commit a complete milestone as one large change merely to save review time. Each commit SHOULD be independently understandable and, where feasible, independently reversible.
2. **One coherent intent per commit:** a single feature or fix MAY span Domain, Application, Infrastructure, Presentation, UI, and its tests when those changes implement one cohesive behavior. Atomic does not mean one file or one layer. Avoid unrelated formatting, refactors, generated artifacts, or bug fixes in the same commit; include required generated files only with the change that produces them.
3. **Meaningful scope required:** use a stable lowercase, kebab-case domain/component name, such as `auth`, `workflow`, `requests`, `approvals`, `database`, `contracts`, `api`, `ui`, `deps`, `pipeline`, `release`, or `docs`. Choose the primary affected subsystem. Do not use catch-all scopes such as `all`, `misc`, or `core` for unrelated edits.
4. **Short message:** write an English, imperative, descriptive subject using verbs such as `add`, `prevent`, `extract`, `document`, or `configure`. Target at most 72 characters for the complete subject, with no trailing period. Do not use a broad subject to hide unrelated changes.
5. **Stage deliberately:** review unstaged and staged diffs; stage only files/hunks belonging to the intent, for example with `git add -p`, then inspect `git diff --cached` before committing. Never commit secrets, local environment configuration, private keys, recovery credentials, personal or customer information, or generated data dumps.
6. **Tests belong with their behavior:** include directly related tests/fixtures in implementation and fix commits when practical. Test-only changes SHOULD use `test(<scope>)`; behavior-changing bug fixes SHOULD use `fix(<scope>)` with a regression test when practical. Pipeline-only changes SHOULD use `ci(<scope>)`.
7. **Approved types are exhaustive:** use ONLY `feat`, `fix`, `docs`, `chore`, `refactor`, `test`, `perf`, `ci`, or `revert`. Types such as `style` and `build` are not approved; classify accurately under an approved type or request an owner decision if none fits. Reverts MUST identify reverted commits in the body when possible while retaining the scoped subject format.
8. **Merge and release operations:** Git-generated merge subjects, immutable release tag annotations, and automated version metadata are tooling records, not exceptions for manually authored work. Release authorization is separate from commit wording: no commit subject may by itself authorize or trigger production publication.
9. **Efficient review:** multiple scoped commits may belong to one feature pull request or milestone. This convention does not require a separate PR for every commit or a mandatory commit-message GitHub rule. Preserve the existing issue, teammate-review, staging/integration, release-review, and traceability requirements; commits remain smaller than milestones.
10. **Authority:** this convention governs how to write future commits; it does not authorize committing, amending/rebasing history, pushing, or publishing. Obtain separate explicit user authorization for those operations. Authorized source/configuration/documentation edits remain permitted without implying authorization to record or publish them.

Example: one foundation milestone split into scoped commits:

```text
chore(workspaces): configure npm workspace packages
chore(api): configure Elysia Node runtime
chore(ui): configure React Router SSR foundation
test(contracts): verify shared health response schema
test(database): guard isolated PostgreSQL targets
ci(pipeline): run workspace verification
docs(setup): document local development commands
```

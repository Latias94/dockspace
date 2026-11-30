# Maintaining Dockspace

## Names and repository structure

The product and GitHub repository are **Dockspace** ([`Latias94/dockspace`](https://github.com/Latias94/dockspace)). The primary library is UI-framework-neutral; egui is an adapter.

Keep these names distinct:

| Name | Role |
| --- | --- |
| `dockspace` | Core crate and repository slug |
| `dockspace_winit` | Window input, per-window repaint scheduling, and optional native lifecycle helpers for winit hosts |
| `egui_dockspace` | Official egui adapter crate |
| `egui_dockspace_native` | Experimental unpublished native adapter with a synchronous winit runner |
| `dockspace_host_conformance` | Shared test-scenario crate |

Keep one repository. Core, adapters and conformance scenarios currently evolve together, and independent consumer workspaces already test their separation. Splitting repositories would add release coordination before it has a concrete benefit. Keep the official and fork-backed Cargo workspaces separate.

Use a concrete GitHub About description, such as "Renderer-neutral docking for Rust editor UIs, with egui adapters." Suggested topics are `rust`, `docking`, `egui`, `gui` and `editor`. Point the homepage at a maintained user guide or demo once one is hosted; avoid linking an internal plan as the product homepage.

## Source modules

Keep state and the operations which advance it together. A file's length alone does not justify another layer: inspect production code separately from tests. Use Rust's ordinary `module.rs` and `module/` layout so source navigation follows module ownership without `#[path]` aliases.

The core public entry points are `geometry`, `model`, `policy`, `close`, `host`, `runtime`, and optional `motion`. The runtime keeps session, frame, and report entry points at `dockspace::runtime`, with protocol types in `pointer`, `paint`, `native`, `close`, and `persistence` (`serde`). Keep internal protocols and their tests in the modules that own them.

| Area | Owner | Responsibilities |
| --- | --- | --- |
| Durable topology | `dockspace/src/graph/` | Graph storage, commands, checked transactions, canonicalization, validation and read-only queries |
| Ordered input | `dockspace/src/input/` | Provider ingress, pointer journals, receiver receipts and frozen output evidence for one journal reduction |
| Gestures and targeting | `dockspace/src/interaction/` | Gesture state, deadlines, target acquisition and immutable drop geometry/resolution |
| Presentation | `dockspace/src/presentation/` | Layout projection, measurement manifests, compiled scenes, tab strips, exact hit geometry and output observation |
| Platform lifecycle | `dockspace/src/platform/` | Provider authority, effects, observed coordinates, window bindings, focus and viewport coordination |
| Atomic publication | `dockspace/src/engine/` | Reducer transactions, pending mutation progress, logical surface recovery, commit events and resource retention |
| Host integration kit | `dockspace/src/host/` | Three-tier framework-neutral display lists, paint visitors, logical host driver and native multiview helpers |
| Persistence | `dockspace/src/persistence/` | Workspace snapshots, item-key mapping, documents and window placement preferences |
| Shared window resources | `dockspace_winit/src/native/host.rs` | Exact native window bindings, initial placement retries, observations, and retirement |
| Shared egui GPU resources | `egui_dockspace/src/winit/renderer.rs` | Shared WGPU device and textures, with per-window surfaces and presentation recovery |
| Native event loop | `egui_dockspace_native/src/runner.rs` and `runner/` | Root and child composition, provisional window lifecycle, and synchronous renderer settlement |
| Native pointer normalization | `egui_dockspace_native/src/pointer_event/` | Device enrollment, mouse button tails and scroll phases before core ingress |
| Framework hit translation | `egui_dockspace_native/src/receiver.rs` | Match exact presented egui artifacts and independently resolve delivery/hover lanes |

Directory grouping does not create another state owner. `DockEngine` remains the single writer; its presentation authority, pending mutations and platform coordinator keep their existing publication and cancellation responsibilities. Shared geometry and stable identities remain small root modules. Public policy and close modules explicitly export application-facing types while their rule and plan implementations remain private to the crate.

Keep private tests in the matching `module/tests.rs` or narrowly named child modules. Test helpers stay private to their module unless multiple production consumers justify a shared interface. Moving a test must preserve its behavior and must not widen production visibility just to keep it compiling.

## Documentation ownership

- The root README answers what the project does, how to try it and which host to choose. Keep it short and avoid dated implementation history.
- Crate READMEs describe installation, first use and customization. Packaged guides retain the complete host contracts.
- `docs/EXAMPLES.md` owns the run-command catalog and explains example limits.
- `CONTRIBUTING.md` owns development commands; CI owns the executable gates.
- `docs/adr/` records the few architectural decisions whose trade-offs are hard to recover from code. Keep current contracts in guides, not in old plans.
- Keep build outputs, benchmark samples and dated qualification logs outside the source tree. Attach relevant source/environment details to CI artifacts or releases. Results do not silently expand platform or performance claims.

## Registry releases

Registry releases publish `dockspace`, `dockspace_winit`, and `egui_dockspace` in dependency order. Their versions follow `[workspace.package].version`, and project dependencies declare a local path and the matching registry version. Confirm crate and generated documentation availability before announcing a release.

Use the pinned Rust 1.100 toolchain for release packaging. Cargo can verify and publish multiple workspace packages in dependency order, including dependencies not yet published to the registry. Do not maintain a separate temporary registry or bypass package verification.

### Prepare and verify

1. Finalize package metadata, check declared license texts and third-party notices, and prepare release notes for the selected revision.
2. Pass the normal CI gates and the applicable native qualification, including default and persistence consumers. For changes to the native runner or fork pins, verify the eight live scenarios on a macOS desktop and in the X11 profile with Xvfb, Openbox, and software WGPU. Check Wayland with its separate client-local profile. See [platform support](PLATFORM_SUPPORT.md#verification-and-limits).
3. Inspect archive contents with `cargo package -p <crate> --all-features --locked --list`. Include the core example, the winit host README, and the egui application examples. The READMEs link to the guides in this repository.
4. Run the joint dry run from a clean checkout:

   ```sh
   cargo publish --dry-run --locked --all-features \
     -p dockspace -p dockspace_winit -p egui_dockspace
   ```

   Cargo prints `warning: aborting upload due to dry run` for each package because verification ends before upload. The archives and their build verification must produce zero warnings.
5. Get the maintainer's explicit approval for the verified revision before pushing its release tag, publishing packages, publishing the GitHub Release, or deploying the release to production.

The [Release workflow](../.github/workflows/release.yml) verifies the same three packages with `cargo package`, uploads the verified `.crate` archives from `target/package`, and reuses the full CI workflow. Using the package command keeps artifact collection on Cargo's documented archive path; publication dry runs use temporary archives. Dispatch it on `main` with `publish=false` for a release rehearsal. This default mode does not request a registry token or upload packages to crates.io.

### First publication and Trusted Publishing

[crates.io currently requires an initial API-token publication](https://crates.io/docs/trusted-publishing) before a crate owner can configure Trusted Publishing. For the first release, use a short-lived token with the required publication permissions locally and run the joint command above without `--dry-run`. Do not commit or log the token. Verify all three registry packages and their generated documentation before announcing the release or adding installation links.

After the first publication, configure a trusted publisher for **each** crate:

| crates.io setting | Value |
| --- | --- |
| Repository owner | `Latias94` |
| Repository name | `dockspace` |
| Workflow filename | `release.yml` |
| Environment | `crates-io` |

Create the matching GitHub environment with the desired reviewer and deployment rules. The workflow grants `id-token: write` only to the publication job and exchanges its OIDC identity through the pinned official [`rust-lang/crates-io-auth-action`](https://github.com/rust-lang/crates-io-auth-action). The action revokes the short-lived token when the job finishes. No long-lived registry secret is required for subsequent releases.

To publish a subsequent version, update the shared version and matching project dependency versions, commit, and create `v<version>` on the verified revision. Dispatch Release at that tag with `publish=true`. The workflow requires the tag to match the manifest version and its commit to belong to `main` history, then passes CI and package verification before entering the `crates-io` environment. Only the three public crates are selected for publication. Tag creation alone does not publish anything.

### Experimental native adapter and fork distribution policy

`egui_dockspace_native` uses `publish = false`. The native forks supply completed-pass hit-test authority, native pointer facts, capture loss, and platform window controls. The native adapter now runs directly on synchronous winit with the shared `WgpuRenderer` and registry `egui-wgpu`. Official `egui_dockspace` examples still use crates.io `eframe` as a development dependency in the official workspace.

The `0.2.0` compatibility triplet is Dockspace `v0.2.0`, `Latias94/egui` `v0.37.0-dockspace.3`, and `Latias94/winit` `v0.30.13-dockspace.2`. The `.3` egui tag restores viewport-local egui cancellation when the platform revokes pointer capture. The native workspace patches exactly `egui`, `egui-winit`, and `winit`. See the [native manifest](../integration/egui-fork-workspace/Cargo.toml), [lockfile](../integration/egui-fork-workspace/Cargo.lock), and [downstream patch snippet](../crates/egui_dockspace_native/README.md#fork-patches).

1. Keep the original crate names and distribute forks through immutable Git release tags. The consuming application adds `[patch.crates-io]` at its workspace root so this adapter and crates.io widgets resolve the same egui types. Cargo applies patches from that root for the whole workspace.
2. Maintain a release branch for each supported upstream minor line. Keep required native changes separate from performance experiments and update the native manifest and lockfile together. Record the matching Dockspace, egui, and winit tags and the patch snippet in each native release note and the native README.
3. Sync on stable upstream minor releases and rerun native qualification on the candidate pins before tagging a new triplet. Keep the official workspace on registry dependencies and verify it independently.
4. Prefer small, self-contained upstream changes for egui hit-test observations and winit pointer, capture, and window behavior. Remove the corresponding fork changes once upstream versions provide the required behavior.

Registry publication of the native adapter requires its dependency graph to resolve from crates.io in a clean external consumer and pass native qualification. Keep the separate locked workspace for the fork-backed adapter until then.

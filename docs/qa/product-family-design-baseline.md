# GleanIt product-family design baseline

This ledger freezes source provenance and release support classes. The formal product is the Linux CLI/daemon/host flow. Website, loopback Web, and GTK are auxiliary governance surfaces and cannot be counted as the primary product.

- Candidate HEAD: `6fbb62b5efce3439f35d27133b32bade348a7b92`
- Rollback commit: `15a0a82ac7cf05805c414d6380d72b1e04cea669`
- Source: `bee7e7bd17dbdf5f2da674034c3d5265c735d0a2`; Git tree object ID `e08476f2e00d3a63790d2c29d8abe52e56b11964`; local release file-set SHA-256 `4f8b478bf2b5932ce537dddf7edf95182c5bbc062d6c5bd5662bcffaa06757c8`
- Verifier: `sha256sum -c packages/design-system/SHA256SUMS`

## Task 4 contract evidence

- Product anchor: Linux install → `quetzalcoatld` → Coding Agent host connection/status → memory governance. This is the only formal product flow in this ledger.
- Auxiliary boundary: the website provides installation and reference material; loopback Web and GTK only read or sign through local governance interfaces. Runtime tests reject conversation inputs, non-`sea_*` RPC methods and non-loopback requests.
- Theme contract: `dark | morning`, default `dark`. `light` is a one-read legacy alias rewritten to `morning`; explicit choice ignores OS appearance. Website origin, loopback governance origin and GTK desktop config are independent namespaces.
- Shared state contract: daemon unavailable, interface unavailable, read failure, empty state, write failure, disabled writes, baseline signing, device revoke and four-part host status keep the same meaning across auxiliary governance surfaces.
- Automated evidence at the Task 4 fix candidate: website tests 96/96, production build, and browser QA across 16 route/viewport combinations; design checksums 20/20; loopback Web unit tests 149/149 and Playwright 47/47; Web production build; Linux desktop unit tests 9/9 and integration tests 17/17 under Xvfb (3 child probes are intentionally ignored because their parent tests execute them). `surfaces/web/e2e/theme.spec.ts` uses an explicit static/auth/`sea_*` RPC allowlist and proves fetch, XHR, beacon and WebSocket violations are caught. `surfaces/linux/tests/dynamic_link_and_ui.rs` renders every required state in both themes, including failed and successful device revoke.
- Deferred evidence: a visible-session Linux capture and the full formal install/host flow remain `apps-design` Task 9 real-runtime acceptance; this baseline does not claim them.

<!-- surface-ledger-v1 -->
```json
{
  "schema_version": 1,
  "product": "GleanIt",
  "product_head": "6fbb62b5efce3439f35d27133b32bade348a7b92",
  "verifier_command": "sha256sum -c packages/design-system/SHA256SUMS",
  "source": {
    "commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
    "gitTree": "e08476f2e00d3a63790d2c29d8abe52e56b11964",
    "fileSetSha256": "4f8b478bf2b5932ce537dddf7edf95182c5bbc062d6c5bd5662bcffaa06757c8"
  },
  "surfaces": [
    {
      "surface_id": "gleanit-website",
      "entrypoint": "website docs/download",
      "platform": "Web",
      "class": "auxiliary",
      "owner_task": "design-baseline Tasks 4 and 5",
      "state": "verified_auxiliary",
      "evidence": {
        "platform": "Playwright Chromium on Linux",
        "runtime": "dark/morning browser QA across 16 route/viewport combinations",
        "verification": "Task 4 website check, production build and theme-browser runtime passed"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "6fbb62b5efce3439f35d27133b32bade348a7b92",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-loopback-web-governance",
      "entrypoint": "surfaces/web via qz open",
      "platform": "Local loopback Web",
      "class": "auxiliary",
      "owner_task": "design-baseline Tasks 4 and 5",
      "state": "verified_auxiliary",
      "evidence": {
        "platform": "Playwright Chromium on Linux",
        "runtime": "real-daemon loopback read plus mock-daemon governance writes and strict network allowlist",
        "verification": "Task 4 Web 149 unit and 47 browser tests passed"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "6fbb62b5efce3439f35d27133b32bade348a7b92",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-linux-gtk-governance",
      "entrypoint": "surfaces/linux",
      "platform": "Linux / Rust GTK",
      "class": "auxiliary",
      "owner_task": "design-baseline Tasks 4 and 5",
      "state": "verified_auxiliary",
      "evidence": {
        "platform": "Linux 7.0.0-43-generic; GTK 4.22.4; libadwaita 1.9.1; Xvfb",
        "runtime": "both-theme GTK state contract, real daemon read/write and desktop binary smoke",
        "verification": "Task 4 GTK 9 unit and 17 integration tests passed; visible-session capture remains downstream apps-design evidence"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "6fbb62b5efce3439f35d27133b32bade348a7b92",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-linux-host-flow",
      "entrypoint": "qz / quetzalcoatld / OpenCode host integration",
      "platform": "Linux CLI/daemon/OpenCode",
      "class": "formal",
      "owner_task": "apps-design Task 9",
      "state": "pending_runtime_evidence",
      "evidence": {
        "platform": "Linux distribution and OpenCode version pending",
        "runtime": "install → daemon → host connection/status → memory governance run pending",
        "verification": "pending apps-design Task 9 real host-flow acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "6fbb62b5efce3439f35d27133b32bade348a7b92",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-macos-shell",
      "entrypoint": "surfaces/macos",
      "platform": "macOS",
      "class": "excluded",
      "owner_task": "design-baseline Task 5",
      "state": "out_of_release_scope",
      "evidence": {
        "platform": "none",
        "runtime": "shell excluded by 2026-12-04 launch scope",
        "verification": "excluded surface; does not block design-baseline acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "6fbb62b5efce3439f35d27133b32bade348a7b92",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-windows-shell",
      "entrypoint": "surfaces/windows",
      "platform": "Windows",
      "class": "excluded",
      "owner_task": "design-baseline Task 5",
      "state": "out_of_release_scope",
      "evidence": {
        "platform": "none",
        "runtime": "shell excluded by 2026-12-04 launch scope",
        "verification": "excluded surface; does not block design-baseline acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "6fbb62b5efce3439f35d27133b32bade348a7b92",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-mobile",
      "entrypoint": "none",
      "platform": "iOS / Android",
      "class": "excluded",
      "owner_task": "design-baseline Task 5",
      "state": "out_of_release_scope",
      "evidence": {
        "platform": "none",
        "runtime": "mobile governance requires separate approval",
        "verification": "excluded surface; does not block design-baseline acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "6fbb62b5efce3439f35d27133b32bade348a7b92",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    }
  ]
}
```

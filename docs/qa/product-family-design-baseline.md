# GleanIt product-family design baseline

This ledger freezes source provenance and release support classes. The formal product is the Linux CLI/daemon/host flow. Website, loopback Web, and GTK are auxiliary governance surfaces and cannot be counted as the primary product.

- Candidate HEAD: `11fa73894758286c30c8ee0293f6b7d0ffe7c07d`
- Rollback commit: `15a0a82ac7cf05805c414d6380d72b1e04cea669`
- Source: `bee7e7bd17dbdf5f2da674034c3d5265c735d0a2`; Git tree object ID `e08476f2e00d3a63790d2c29d8abe52e56b11964`; local release file-set SHA-256 `e136c86390c354839336244502642bf4f7b8df5bf5c769069ab3b302faa2af47`
- Verifier: `sha256sum -c packages/design-system/SHA256SUMS`

<!-- surface-ledger-v1 -->
```json
{
  "schema_version": 1,
  "product": "GleanIt",
  "product_head": "11fa73894758286c30c8ee0293f6b7d0ffe7c07d",
  "verifier_command": "sha256sum -c packages/design-system/SHA256SUMS",
  "source": {
    "commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
    "gitTree": "e08476f2e00d3a63790d2c29d8abe52e56b11964",
    "fileSetSha256": "e136c86390c354839336244502642bf4f7b8df5bf5c769069ab3b302faa2af47"
  },
  "surfaces": [
    {
      "surface_id": "gleanit-website",
      "entrypoint": "website docs/download",
      "platform": "Web",
      "class": "auxiliary",
      "owner_task": "Task 4 / Task 5",
      "state": "pending_runtime_evidence",
      "evidence": {
        "platform": "browser/version pending",
        "runtime": "website docs/download run pending",
        "verification": "pending Task 5 real-runtime acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "11fa73894758286c30c8ee0293f6b7d0ffe7c07d",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-loopback-web-governance",
      "entrypoint": "surfaces/web via qz open",
      "platform": "Local loopback Web",
      "class": "auxiliary",
      "owner_task": "Task 4 / Task 5",
      "state": "pending_runtime_evidence",
      "evidence": {
        "platform": "browser/version pending",
        "runtime": "local governance runtime run pending",
        "verification": "pending Task 5 real-runtime acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "11fa73894758286c30c8ee0293f6b7d0ffe7c07d",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-linux-gtk-governance",
      "entrypoint": "surfaces/linux",
      "platform": "Linux / Rust GTK",
      "class": "auxiliary",
      "owner_task": "Task 4 / Task 5",
      "state": "pending_runtime_evidence",
      "evidence": {
        "platform": "distribution/desktop/GTK pending",
        "runtime": "governance binary run pending",
        "verification": "pending Task 5 real-runtime acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "11fa73894758286c30c8ee0293f6b7d0ffe7c07d",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-linux-host-flow",
      "entrypoint": "qz / quetzalcoatld / OpenCode host integration",
      "platform": "Linux CLI/daemon/OpenCode",
      "class": "formal",
      "owner_task": "Task 4 / Task 5",
      "state": "pending_runtime_evidence",
      "evidence": {
        "platform": "Linux distribution and OpenCode version pending",
        "runtime": "install → daemon → host connection/status → memory governance run pending",
        "verification": "pending Task 5 real-runtime acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "11fa73894758286c30c8ee0293f6b7d0ffe7c07d",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-macos-shell",
      "entrypoint": "surfaces/macos",
      "platform": "macOS",
      "class": "excluded",
      "owner_task": "Task 5",
      "state": "out_of_release_scope",
      "evidence": {
        "platform": "none",
        "runtime": "shell excluded by 2026-12-04 launch scope",
        "verification": "pending Task 5 real-runtime acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "11fa73894758286c30c8ee0293f6b7d0ffe7c07d",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-windows-shell",
      "entrypoint": "surfaces/windows",
      "platform": "Windows",
      "class": "excluded",
      "owner_task": "Task 5",
      "state": "out_of_release_scope",
      "evidence": {
        "platform": "none",
        "runtime": "shell excluded by 2026-12-04 launch scope",
        "verification": "pending Task 5 real-runtime acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "11fa73894758286c30c8ee0293f6b7d0ffe7c07d",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    },
    {
      "surface_id": "gleanit-mobile",
      "entrypoint": "none",
      "platform": "iOS / Android",
      "class": "excluded",
      "owner_task": "Task 5",
      "state": "out_of_release_scope",
      "evidence": {
        "platform": "none",
        "runtime": "mobile governance requires separate approval",
        "verification": "pending Task 5 real-runtime acceptance"
      },
      "source_commit": "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2",
      "design_commit": "11fa73894758286c30c8ee0293f6b7d0ffe7c07d",
      "artifact_version": "qz-gleanit-1",
      "rollback_commit": "15a0a82ac7cf05805c414d6380d72b1e04cea669"
    }
  ]
}
```

# Obsidian Vault & Knowledge Graph

`thoth` is designed to work directly with an Obsidian vault (and optionally sync cleanly via Git).

![Obsidian Graph View](../images/obsidian-graph.png)

## Directory Layout

```text
<vault>/
├── .gitignore                                # ignores .audio/, .queue/, .thoth-index.toml
├── .audio/                                   # optional compressed .ogg archive
│   └── rec-YYYYMMDD_HHMMSS-<slug>/
│       ├── mic.ogg
│       └── system.ogg
├── .queue/                                   # pending recordings waiting to be processed
├── .thoth-index.toml                         # tag vocabulary + recent notes index
└── YYYY/
    └── MM/
        └── DD/
            └── rec-YYYYMMDD_HHMMSS-<slug>/
                ├── raw.md                    # chronological transcript
                └── YYYY-MM-DD - <Title>.md   # structured Obsidian summary
```

When `thoth` initializes a vault, it automatically ensures `.gitignore` excludes `.audio/`, `.queue/`, and `.thoth-index.toml` so heavy binary audio files and local caches stay out of Git commits.

## Generated Note Format

Each summary note includes YAML frontmatter, an Obsidian callout block, localized headings (`en`, `pt-BR`, `es`), and a link back to the raw transcript:

```markdown
---
date: 2026-12-18
time: "14:30"
duration: "03:05"
type: recording
tags: [architecture, api]
related:
  - "[[2026-12-10 - API Design]]"
---

# API v2 Alignment

> [!summary]
> Aligned migration scope and gradual rollout timeline behind a feature flag.

## Topics

### Database

- Postgres chosen over MongoDB for transactional guarantees.

### Rollout

- Gradual rollout behind a feature flag before full cutover.

## Decisions

- Ship v2 behind a feature flag.

## Action Items

- [ ] Create initial migration script.

## Waiting On

- E2E walkthrough videos shared for review.

## Related

- [[2026-12-10 - API Design]]

---

Source: [Raw transcript](./raw.md)
```

Empty sections (e.g., if a call had no `Waiting On` items or no `Decisions`) are omitted automatically to keep notes crisp.

## Reusable Tags & Validated `[[wikilinks]]`

To prevent tag sprawl and broken links in Obsidian's Graph View, `thoth` maintains `<vault>/.thoth-index.toml`:

- **Controlled tag vocabulary:** Existing tags (normalized to lowercase kebab-case) and their short descriptions are passed to the LLM prompt so it reuses existing tags before inventing new ones.
- **Hallucination-proof wikilinks:** Recent note titles from the index are provided to the LLM as candidates for `related` links. Before writing Markdown, `thoth` validates every proposed `[[wikilink]]` against the real list of known notes—any invented or non-existent link is silently discarded.

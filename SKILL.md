---
name: research-master
description: Unified academic literature search, DOI lookup, citation analysis, PDF download/reading, and BibTeX/CSL export across 32+ research databases from one Rust CLI, MCP server, and Cloudflare Worker.
license: MIT
---

# Research Master

`research-master` provides unified access to 32+ academic research databases (arXiv, Semantic Scholar, OpenAlex, PubMed, Europe PMC, Crossref, DBLP, bioRxiv, ClinicalTrials, NASA ADS, INSPIRE-HEP, and more) via CLI, MCP server, and Cloudflare Worker.

## Installation

```bash
# Homebrew (macOS)
brew tap hongkongkiwi/research-master && brew install research-master

# Cargo
cargo install --git https://github.com/hongkongkiwi/research-master
```

## CLI

```bash
# Search papers across sources
research-master search "transformer architecture" --max-results 10
research-master search "climate change" --year 2020-2025 --max-results 5

# Search by author
research-master author "Yoshua Bengio" --max-results 10

# Look up a paper by DOI
research-master lookup-by-doi 10.1038/nature12373

# Citations and related papers
research-master citations 2310.12345 --source arxiv
research-master related 2310.12345 --source arxiv

# Download and extract PDF text (requires poppler for full text)
research-master download 2310.12345 --source arxiv --output-path ./papers/
research-master read 2310.12345 --source arxiv --path ./paper.pdf

# Format citations and check source health
research-master cite 10.48550/arXiv.1706.03762 --style bibtex
research-master doctor
research-master sources
```

## MCP Server

```bash
# Stdio MCP (default — for Claude Desktop, Zed, Cursor, Codex, Gemini CLI)
research-master mcp --stdio

# Native Streamable HTTP at http://localhost:3000/ (legacy --transport sse uses /sse)
research-master mcp --transport http --port 3000
```

Example MCP client config:

```json
{
  "mcpServers": {
    "research-master": {
      "command": "research-master",
      "args": ["mcp", "--stdio"]
    }
  }
}
```

### Core MCP Tools

| Tool | Description | Available in CF Worker |
| --- | --- | --- |
| `search_papers` | Search papers across academic sources with query and year filters | Yes (arXiv, OpenAlex, Semantic Scholar, Crossref, Europe PMC, DBLP) |
| `search_by_author` | Search papers by author name | Yes (OpenAlex, arXiv, Semantic Scholar) |
| `get_paper` | Fetch paper metadata by arXiv ID, DOI, PMID, OpenAlex ID, or Semantic Scholar ID | Yes |
| `lookup_by_doi` | Resolve a DOI to full paper metadata | Yes |
| `get_citations` | List papers citing a target paper | Yes |
| `get_references` | List papers referenced by a target paper | Yes |
| `list_sources` | List configured research sources and capabilities | Yes |
| `download_paper`, `read_paper`, `export_papers`, Zotero/library tools | Local PDF downloads, poppler text extraction, local library and Zotero sync | No (native CLI/MCP only) |

## Cloudflare Worker

The `worker/` directory contains a pure Rust WASM Cloudflare Worker (`worker = "0.9"`) exposing the core pure-HTTP academic search, lookup, and citation tools over Streamable HTTP at `/mcp` and a health check at `/health`.

Build with Rust 1.91 or newer, the `wasm32-unknown-unknown` target and `cargo install worker-build --version 0.9.0 --locked`.

Worker secrets:
- `SEMANTIC_SCHOLAR_API_KEY`: Higher rate limits for Semantic Scholar Graph API.
- `MCP_API_KEY`: Required Bearer token for `/mcp`.

```bash
cd worker
./build.sh
wrangler secret put MCP_API_KEY
wrangler deploy
```

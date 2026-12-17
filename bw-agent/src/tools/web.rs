//! In-process Web tools (`web_search` and `web_fetch`).
//!
//! Backed by clean-room SSRF-guarded HTTP(S) fetching, HTML->Markdown conversion,
//! 1-hour RAM LRU cache with ETag 304 support, smart structural digests, and
//! sub-millisecond BM25/section/line drill-down.

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::ToolPack;
use crate::tools::{web_core, Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

pub struct WebSearchTool;

impl Tool for WebSearchTool {
    fn name(&self) -> &'static str {
        "web_search"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Web
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Search the web via Brave Search API and return numbered results (title, URL, snippet). Set fetch_top (1-4) to also fetch and smart-digest top result pages in parallel (cached in RAM for instant web_fetch drill-down).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query" },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 15, "description": "Max results (default 8, cap 15)" },
                    "fetch_top": { "type": "integer", "minimum": 0, "maximum": 4, "description": "Fetch & smart-digest top N pages in parallel (0-4, default 0)" },
                    "max_chars": { "type": "integer", "minimum": 1000, "maximum": 24000, "description": "Total byte budget for fetched page digests (default 10000)" }
                },
                "required": ["query"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        args.get("query")
            .and_then(Value::as_str)
            .unwrap_or("web_search")
            .to_string()
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            match web_core::run_web_search(&args, ctx.brave_api_key.as_deref()).await {
                Ok(text) => ToolOutput::ok(text),
                Err(e) => ToolOutput::err(e),
            }
        })
    }
}

pub struct WebFetchTool;

impl Tool for WebFetchTool {
    fn name(&self) -> &'static str {
        "web_fetch"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Web
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Fetch an HTTP/HTTPS URL into clean Markdown with a 1-hour RAM cache. Large pages return a line-numbered structural map (smart digest); re-call with section, query (BM25), find, or start_line/end_line to drill down in <1 ms.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "HTTP or HTTPS URL to fetch" },
                    "section": { "type": "string", "description": "Drill-down: matching heading/breadcrumb substring" },
                    "query": { "type": "string", "description": "Drill-down: BM25 passage search" },
                    "find": { "type": "string", "description": "Drill-down: literal substring search with breadcrumbs" },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 },
                    "max_chars": { "type": "integer", "minimum": 500, "maximum": 32000 },
                    "raw": { "type": "boolean" },
                    "fresh": { "type": "boolean" }
                },
                "required": ["url"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        args.get("url")
            .and_then(Value::as_str)
            .unwrap_or("web_fetch")
            .to_string()
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            match web_core::run_web_fetch(&args).await {
                Ok(text) => ToolOutput::ok(text),
                Err(e) => ToolOutput::err(e),
            }
        })
    }
}

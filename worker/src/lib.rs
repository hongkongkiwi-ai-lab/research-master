use quick_xml::events::Event;
use quick_xml::Reader;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use worker::{
    Context, Env, Fetch, Headers, Method, Request, RequestInit, Response, Result as WorkerResult,
};

const SERVER_NAME: &str = "research-master";
const SERVER_VERSION: &str = "0.1.0";
const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";
const USER_AGENT: &str =
    "research-master-worker/0.1.0 (https://github.com/hongkongkiwi/research-master)";

#[derive(Debug, Clone, Serialize)]
struct PaperSummary {
    id: String,
    source: String,
    title: String,
    authors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    year: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    doi: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pdf_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    venue: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    citations: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    abstract_text: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SearchPapersArgs {
    /// Search query string.
    query: String,
    /// Specific source: arxiv, semantic, openalex, crossref, pubmed, europe_pmc, dblp, or omit for core open sources.
    #[serde(default)]
    source: Option<String>,
    /// Maximum results per source (1-50, default 10).
    #[serde(default)]
    max_results: Option<usize>,
    /// Optional publication year or range (e.g. "2024" or "2020-2025").
    #[serde(default)]
    year: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SearchByAuthorArgs {
    /// Author name to search for.
    author: String,
    /// Specific source: openalex, semantic, arxiv (default: openalex + arxiv).
    #[serde(default)]
    source: Option<String>,
    /// Maximum results per source (1-50, default 10).
    #[serde(default)]
    max_results: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GetPaperArgs {
    /// Paper identifier (arXiv ID like '2301.12345', DOI like '10.1038/nature12373', PubMed PMID, OpenAlex ID 'W...', or Semantic Scholar ID).
    paper_id: String,
    /// Optional source override (arxiv, crossref, semantic, openalex, pubmed).
    #[serde(default)]
    source: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct LookupByDoiArgs {
    /// Digital Object Identifier (e.g. '10.1038/nature12373').
    doi: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CitationArgs {
    /// Paper ID (DOI, arXiv:<id>, or Semantic Scholar paper ID).
    paper_id: String,
    /// Maximum number of citations/references to return (1-100, default 20).
    #[serde(default)]
    max_results: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ListSourcesArgs {}

fn env_var(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .or_else(|_| env.var(name))
        .ok()
        .map(|v| v.to_string())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

async fn http_get_text(
    url: &str,
    extra_headers: &[(&str, &str)],
) -> std::result::Result<String, String> {
    let headers = Headers::new();
    let _ = headers.set("User-Agent", USER_AGENT);
    let _ = headers.set("Accept", "application/json, application/xml, text/xml, */*");
    for (k, v) in extra_headers {
        let _ = headers.set(k, v);
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Get).with_headers(headers);
    let req = Request::new_with_init(url, &init).map_err(|e| format!("request init error: {e}"))?;
    let mut resp = Fetch::Request(req)
        .send()
        .await
        .map_err(|e| format!("fetch error for {url}: {e}"))?;
    let status = resp.status_code();
    let body = resp
        .text()
        .await
        .map_err(|e| format!("response read error: {e}"))?;
    if !(200..300).contains(&status) {
        let snippet: String = body.chars().take(240).collect();
        return Err(format!("HTTP {status} from {url}: {snippet}"));
    }
    Ok(body)
}

async fn http_get_json(
    url: &str,
    extra_headers: &[(&str, &str)],
) -> std::result::Result<Value, String> {
    let text = http_get_text(url, extra_headers).await?;
    serde_json::from_str(&text).map_err(|e| format!("JSON parse error from {url}: {e}"))
}

fn parse_arxiv_atom(xml: &str) -> Vec<PaperSummary> {
    let mut reader = Reader::from_str(xml);
    let mut author_name = String::new();
    let mut buf = Vec::new();
    let mut papers = Vec::new();
    let mut in_entry = false;
    let mut current_tag = String::new();
    let mut in_author = false;

    let mut id = String::new();
    let mut title = String::new();
    let mut summary = String::new();
    let mut published = String::new();
    let mut authors: Vec<String> = Vec::new();
    let mut pdf_url: Option<String> = None;
    let mut doi: Option<String> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if name == "entry" {
                    in_entry = true;
                    id.clear();
                    title.clear();
                    summary.clear();
                    published.clear();
                    authors.clear();
                    pdf_url = None;
                    doi = None;
                } else if in_entry {
                    if name == "author" {
                        in_author = true;
                        author_name.clear();
                    } else if name == "link" {
                        let mut href = None;
                        let mut link_title = None;
                        for attr in e.attributes().flatten() {
                            let k = String::from_utf8_lossy(attr.key.as_ref()).to_string();
                            let v = String::from_utf8_lossy(&attr.value).to_string();
                            if k == "href" {
                                href = Some(v);
                            } else if k == "title" {
                                link_title = Some(v);
                            }
                        }
                        if link_title.as_deref() == Some("pdf") {
                            pdf_url = href;
                        }
                    }
                    current_tag = name;
                }
            }
            Ok(Event::Empty(e)) => {
                if in_entry && e.name().as_ref() == b"link" {
                    let mut href = None;
                    let mut link_title = None;
                    for attr in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(attr.key.as_ref()).to_string();
                        let v = String::from_utf8_lossy(&attr.value).to_string();
                        if k == "href" {
                            href = Some(v);
                        } else if k == "title" {
                            link_title = Some(v);
                        }
                    }
                    if link_title.as_deref() == Some("pdf") {
                        pdf_url = href;
                    }
                }
            }
            Ok(event @ (Event::Text(_) | Event::GeneralRef(_) | Event::CData(_))) if in_entry => {
                let text = match event {
                    Event::Text(e) => e.decode().unwrap_or_default().into_owned(),
                    Event::CData(e) => e.decode().unwrap_or_default().into_owned(),
                    Event::GeneralRef(e) => e
                        .resolve_char_ref()
                        .ok()
                        .flatten()
                        .map(|c| c.to_string())
                        .or_else(|| {
                            quick_xml::escape::resolve_xml_entity(&e.decode().ok()?)
                                .map(str::to_owned)
                        })
                        .unwrap_or_default(),
                    _ => unreachable!(),
                };
                match current_tag.as_str() {
                    "id" => id.push_str(&text),
                    "title" => title.push_str(&text),
                    "summary" => summary.push_str(&text),
                    "published" => published.push_str(&text),
                    "name" if in_author => author_name.push_str(&text),
                    "arxiv:doi" | "doi" => doi.get_or_insert_with(String::new).push_str(&text),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if name == "author" {
                    in_author = false;
                    if !author_name.trim().is_empty() {
                        authors.push(author_name.trim().to_owned());
                    }
                } else if name == "entry" && in_entry {
                    in_entry = false;
                    let clean_id = arxiv_base(
                        id.trim()
                            .split_once("/abs/")
                            .map_or(id.trim(), |(_, part)| part),
                    )
                    .to_owned();
                    let year = published.get(0..4).and_then(|y| y.parse::<u32>().ok());
                    let url_val = if id.is_empty() {
                        None
                    } else {
                        Some(id.clone())
                    };
                    let clean_title = title.split_whitespace().collect::<Vec<_>>().join(" ");
                    let clean_abs = summary.split_whitespace().collect::<Vec<_>>().join(" ");
                    papers.push(PaperSummary {
                        id: clean_id.clone(),
                        source: "arxiv".to_string(),
                        title: clean_title,
                        authors: authors.clone(),
                        year,
                        doi: doi.clone(),
                        url: url_val,
                        pdf_url: pdf_url
                            .clone()
                            .or_else(|| Some(format!("https://arxiv.org/pdf/{clean_id}.pdf"))),
                        venue: Some("arXiv".to_string()),
                        citations: None,
                        abstract_text: if clean_abs.is_empty() {
                            None
                        } else {
                            Some(clean_abs)
                        },
                    });
                }
                current_tag.clear();
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    papers
}

type Years = std::ops::RangeInclusive<u32>;

fn arxiv_query(query: &str, years: Option<&Years>) -> String {
    match years {
        Some(y) => format!(
            "(all:{query}) AND submittedDate:[{}01010000 TO {}12312359]",
            y.start(),
            y.end()
        ),
        None => format!("all:{query}"),
    }
}

fn europe_pmc_query(query: &str, years: Option<&Years>) -> String {
    match years {
        Some(y) => format!("({query}) AND PUB_YEAR:[{} TO {}]", y.start(), y.end()),
        None => query.to_owned(),
    }
}

fn crossref_url(query: &str, years: Option<&Years>, limit: usize) -> String {
    let mut url = format!(
        "https://api.crossref.org/works?query={}&rows={limit}",
        urlencode(query)
    );
    if let Some(y) = years {
        url.push_str(&format!(
            "&filter=from-pub-date:{}-01-01,until-pub-date:{}-12-31",
            y.start(),
            y.end()
        ));
    }
    url
}

async fn search_arxiv(
    query: &str,
    years: Option<&Years>,
    max_results: usize,
) -> std::result::Result<Vec<PaperSummary>, String> {
    let url = format!(
        "https://export.arxiv.org/api/query?search_query={}&start=0&max_results={}",
        urlencode(&arxiv_query(query, years)),
        max_results
    );
    let xml = http_get_text(&url, &[]).await?;
    Ok(parse_arxiv_atom(&xml))
}

async fn search_arxiv_author(
    author: &str,
    max_results: usize,
) -> std::result::Result<Vec<PaperSummary>, String> {
    let url = format!(
        "https://export.arxiv.org/api/query?search_query=au:{}&start=0&max_results={}",
        urlencode(author),
        max_results
    );
    let xml = http_get_text(&url, &[]).await?;
    Ok(parse_arxiv_atom(&xml))
}

fn parse_openalex_work(w: &Value) -> PaperSummary {
    let id = w
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let title = w
        .get("display_name")
        .or_else(|| w.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let authors = w
        .get("authorships")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    a.get("author")
                        .and_then(|au| au.get("display_name"))
                        .and_then(Value::as_str)
                        .map(|s| s.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let year = w
        .get("publication_year")
        .and_then(Value::as_u64)
        .map(|y| y as u32);
    let doi = w
        .get("doi")
        .and_then(Value::as_str)
        .map(|d| d.trim_start_matches("https://doi.org/").to_string());
    let url = w
        .get("primary_location")
        .and_then(|l| l.get("landing_page_url"))
        .and_then(Value::as_str)
        .or_else(|| w.get("id").and_then(Value::as_str))
        .map(|s| s.to_string());
    let pdf_url = w
        .pointer("/best_oa_location/pdf_url")
        .and_then(Value::as_str)
        .or_else(|| {
            w.pointer("/primary_location/pdf_url")
                .and_then(Value::as_str)
        })
        .map(|s| s.to_string());
    let venue = w
        .get("primary_location")
        .and_then(|l| l.get("source"))
        .and_then(|s| s.get("display_name"))
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let citations = w.get("cited_by_count").and_then(Value::as_u64);

    PaperSummary {
        id,
        source: "openalex".to_string(),
        title,
        authors,
        year,
        doi,
        url,
        pdf_url,
        venue,
        citations,
        abstract_text: None,
    }
}

async fn search_openalex(
    query: &str,
    max_results: usize,
    year: Option<&str>,
) -> std::result::Result<Vec<PaperSummary>, String> {
    let mut url = format!(
        "https://api.openalex.org/works?search={}&per-page={}",
        urlencode(query),
        max_results
    );
    if let Some(y) = year {
        url.push_str(&format!("&filter=publication_year:{}", urlencode(y)));
    }
    let val = http_get_json(&url, &[]).await?;
    let results = val
        .get("results")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_openalex_work).collect())
        .unwrap_or_default();
    Ok(results)
}

async fn search_openalex_author(
    author: &str,
    max_results: usize,
) -> std::result::Result<Vec<PaperSummary>, String> {
    let url = format!(
        "https://api.openalex.org/works?filter=raw_author_name.search:{}&per-page={}",
        urlencode(&serde_json::to_string(author.trim()).map_err(|e| e.to_string())?),
        max_results
    );
    let val = http_get_json(&url, &[]).await?;
    let results = val
        .get("results")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_openalex_work).collect())
        .unwrap_or_default();
    Ok(results)
}

fn parse_s2_paper(p: &Value) -> PaperSummary {
    let id = p
        .get("paperId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let title = p
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let authors = p
        .get("authors")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("name").and_then(Value::as_str).map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let year = p.get("year").and_then(Value::as_u64).map(|y| y as u32);
    let doi = p
        .get("externalIds")
        .and_then(|e| e.get("DOI"))
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let url = p.get("url").and_then(Value::as_str).map(|s| s.to_string());
    let pdf_url = p
        .get("openAccessPdf")
        .and_then(|o| o.get("url"))
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let venue = p
        .get("venue")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let citations = p.get("citationCount").and_then(Value::as_u64);
    let abstract_text = p
        .get("abstract")
        .and_then(Value::as_str)
        .map(|s| s.to_string());

    PaperSummary {
        id,
        source: "semantic".to_string(),
        title,
        authors,
        year,
        doi,
        url,
        pdf_url,
        venue,
        citations,
        abstract_text,
    }
}

async fn search_semantic(
    query: &str,
    max_results: usize,
    year: Option<&str>,
    api_key: Option<&str>,
) -> std::result::Result<Vec<PaperSummary>, String> {
    let mut url = format!(
        "https://api.semanticscholar.org/graph/v1/paper/search?query={}&limit={}&fields=paperId,title,authors,year,venue,citationCount,externalIds,url,openAccessPdf,abstract",
        urlencode(query),
        max_results
    );
    if let Some(y) = year {
        url.push_str(&format!("&year={}", urlencode(y)));
    }
    let headers: Vec<(&str, &str)> = api_key.map(|k| vec![("x-api-key", k)]).unwrap_or_default();
    let val = http_get_json(&url, &headers).await?;
    let results = val
        .get("data")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_s2_paper).collect())
        .unwrap_or_default();
    Ok(results)
}

async fn search_semantic_author(
    author: &str,
    limit: usize,
    key: Option<&str>,
) -> std::result::Result<Vec<PaperSummary>, String> {
    let base = "https://api.semanticscholar.org/graph/v1";
    let headers: Vec<_> = key.map(|k| vec![("x-api-key", k)]).unwrap_or_default();
    let authors = http_get_json(
        &format!(
            "{base}/author/search?query={}&limit=1",
            urlencode(author.trim())
        ),
        &headers,
    )
    .await?;
    let Some(id) = authors.pointer("/data/0/authorId").and_then(Value::as_str) else {
        return Ok(Vec::new());
    };
    let papers=http_get_json(&format!("{base}/author/{}/papers?limit={limit}&fields=paperId,title,authors,year,venue,citationCount,externalIds,url,openAccessPdf,abstract",urlencode(id)),&headers).await?;
    Ok(papers["data"]
        .as_array()
        .into_iter()
        .flatten()
        .map(parse_s2_paper)
        .collect())
}

fn parse_crossref_item(item: &Value) -> PaperSummary {
    let doi = item
        .get("DOI")
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let title = item
        .get("title")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let authors = item
        .get("author")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|a| {
                    let given = a.get("given").and_then(Value::as_str).unwrap_or("");
                    let family = a.get("family").and_then(Value::as_str).unwrap_or("");
                    format!("{given} {family}").trim().to_string()
                })
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let year = item
        .get("published")
        .or_else(|| item.get("issued"))
        .and_then(|p| p.get("date-parts"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_u64)
        .map(|y| y as u32);
    let venue = item
        .get("container-title")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let citations = item.get("is-referenced-by-count").and_then(Value::as_u64);
    let url = item
        .get("URL")
        .and_then(Value::as_str)
        .map(|s| s.to_string());

    PaperSummary {
        id: doi.clone().unwrap_or_default(),
        source: "crossref".to_string(),
        title,
        authors,
        year,
        doi,
        url,
        pdf_url: None,
        venue,
        citations,
        abstract_text: None,
    }
}

async fn search_crossref(
    query: &str,
    years: Option<&Years>,
    max_results: usize,
) -> std::result::Result<Vec<PaperSummary>, String> {
    let url = crossref_url(query, years, max_results);
    let val = http_get_json(&url, &[]).await?;
    let results = val
        .get("message")
        .and_then(|m| m.get("items"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_crossref_item).collect())
        .unwrap_or_default();
    Ok(results)
}

async fn search_europe_pmc(
    query: &str,
    years: Option<&Years>,
    max_results: usize,
) -> std::result::Result<Vec<PaperSummary>, String> {
    let url = format!(
        "https://www.ebi.ac.uk/europepmc/webservices/rest/search?query={}&format=json&pageSize={}",
        urlencode(&europe_pmc_query(query, years)),
        max_results
    );
    let val = http_get_json(&url, &[]).await?;
    let results = val
        .get("resultList")
        .and_then(|r| r.get("result"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|r| {
                    let id = r
                        .get("pmid")
                        .or_else(|| r.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let title = r
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let authors = r
                        .get("authorString")
                        .and_then(Value::as_str)
                        .map(|s| {
                            s.split(',')
                                .map(|a| a.trim().to_string())
                                .filter(|a| !a.is_empty())
                                .collect()
                        })
                        .unwrap_or_default();
                    let year = r
                        .get("pubYear")
                        .and_then(Value::as_str)
                        .and_then(|y| y.parse::<u32>().ok());
                    let doi = r.get("doi").and_then(Value::as_str).map(|s| s.to_string());
                    let venue = r
                        .get("journalTitle")
                        .and_then(Value::as_str)
                        .map(|s| s.to_string());
                    let citations = r.get("citedByCount").and_then(Value::as_u64);
                    PaperSummary {
                        id: id.clone(),
                        source: "europe_pmc".to_string(),
                        title,
                        authors,
                        year,
                        doi,
                        url: r
                            .get("source")
                            .and_then(Value::as_str)
                            .map(|src| format!("https://europepmc.org/article/{src}/{id}")),
                        pdf_url: None,
                        venue,
                        citations,
                        abstract_text: None,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(results)
}

async fn search_dblp(
    query: &str,
    years: Option<&Years>,
    max_results: usize,
) -> std::result::Result<Vec<PaperSummary>, String> {
    let page_size = if years.is_some() { 100 } else { max_results };
    let mut papers = Vec::new();
    let mut offset = 0;
    // Bound outbound requests for broad queries with few year matches.
    for _ in 0..20 {
        let url = format!(
            "https://dblp.org/search/publ/api?q={}&h={page_size}&f={offset}&format=json",
            urlencode(query)
        );
        let val = http_get_json(&url, &[]).await?;
        papers.extend(dblp_page(&val, years, max_results - papers.len()));
        let next = dblp_next_offset(&val, offset, page_size)?;
        if papers.len() == max_results {
            return Ok(papers);
        }
        let Some(next) = next else {
            return Ok(papers);
        };
        offset = next;
    }
    Err("DBLP search exceeded 20 pages. Narrow the search query.".into())
}

fn dblp_hits(val: &Value) -> &[Value] {
    match &val["result"]["hits"]["hit"] {
        Value::Array(items) => items,
        hit @ Value::Object(_) => std::slice::from_ref(hit),
        _ => &[],
    }
}

fn dblp_next_offset(
    val: &Value,
    offset: usize,
    page_size: usize,
) -> std::result::Result<Option<usize>, String> {
    let hits = &val["result"]["hits"];
    let number = |v: &Value| {
        v.as_str()
            .and_then(|s| s.parse::<usize>().ok())
            .or_else(|| v.as_u64()?.try_into().ok())
    };
    let count = dblp_hits(val).len();
    if number(&hits["@first"]).is_some_and(|first| first != offset) {
        return Err("DBLP returned an unexpected page offset".into());
    }
    let next = offset + count;
    let window = number(&hits["@computed"]).or_else(|| number(&hits["@total"]));
    let more = window.map_or(count == page_size, |n| next < n);
    if more && count == 0 {
        return Err("DBLP returned an incomplete page".into());
    }
    Ok(more.then_some(next))
}

fn dblp_page(val: &Value, years: Option<&Years>, remaining: usize) -> Vec<PaperSummary> {
    dblp_hits(val)
        .iter()
        .filter_map(|h| h.get("info"))
        .map(|info| {
            let id = info
                .get("key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let title = info
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let authors = match info.get("authors").and_then(|a| a.get("author")) {
                Some(Value::Array(arr)) => arr
                    .iter()
                    .filter_map(|a| {
                        a.get("text")
                            .and_then(Value::as_str)
                            .or_else(|| a.as_str())
                            .map(|s| s.to_string())
                    })
                    .collect(),
                Some(Value::Object(obj)) => obj
                    .get("text")
                    .and_then(Value::as_str)
                    .map(|s| vec![s.to_string()])
                    .unwrap_or_default(),
                Some(Value::String(s)) => vec![s.clone()],
                _ => Vec::new(),
            };
            let year = info
                .get("year")
                .and_then(Value::as_str)
                .and_then(|y| y.parse::<u32>().ok());
            let doi = info
                .get("doi")
                .and_then(Value::as_str)
                .map(|s| s.to_string());
            let url = info
                .get("url")
                .and_then(Value::as_str)
                .map(|s| s.to_string());
            let venue = info
                .get("venue")
                .and_then(Value::as_str)
                .map(|s| s.to_string());
            PaperSummary {
                id,
                source: "dblp".to_string(),
                title,
                authors,
                year,
                doi,
                url,
                pdf_url: None,
                venue,
                citations: None,
                abstract_text: None,
            }
        })
        .filter(|paper| years.is_none_or(|range| paper.year.is_some_and(|y| range.contains(&y))))
        .take(remaining)
        .collect()
}

fn arxiv_base(id: &str) -> &str {
    id.rsplit_once('v')
        .filter(|(_, v)| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .map_or(id, |(base, _)| base)
}

fn bare_doi(id: &str) -> &str {
    let id = id.trim();
    for prefix in ["https://doi.org/", "http://doi.org/", "doi:"] {
        if id
            .get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        {
            return id[prefix.len()..].trim();
        }
    }
    id
}

fn semantic_id(id: &str) -> String {
    let id = id.trim();
    match detect_source_for_id(id) {
        "crossref" => format!("DOI:{}", bare_doi(id)),
        "pubmed" => format!("PMID:{id}"),
        "arxiv" if !id.to_ascii_lowercase().starts_with("arxiv:") => format!("ARXIV:{id}"),
        _ => id.to_owned(),
    }
}

async fn lookup_doi(doi: &str) -> std::result::Result<PaperSummary, String> {
    let clean = bare_doi(doi);
    let url = format!("https://api.crossref.org/works/{}", urlencode(clean));
    let val = http_get_json(&url, &[]).await?;
    let item = val
        .get("message")
        .ok_or_else(|| format!("DOI not found: {clean}"))?;
    Ok(parse_crossref_item(item))
}

fn detect_source_for_id(paper_id: &str) -> &'static str {
    let trimmed = paper_id.trim();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return "pubmed";
    }
    if bare_doi(trimmed).starts_with("10.") {
        "crossref"
    } else if trimmed.starts_with("W") && trimmed[1..].chars().all(|c| c.is_ascii_digit()) {
        "openalex"
    } else if trimmed.to_ascii_lowercase().starts_with("arxiv:")
        || arxiv_base(trimmed)
            .split_once('/')
            .is_some_and(|(archive, num)| {
                !archive.is_empty()
                    && archive
                        .bytes()
                        .all(|b| b.is_ascii_alphabetic() || matches!(b, b'-' | b'.'))
                    && num.len() == 7
                    && num.bytes().all(|b| b.is_ascii_digit())
            })
        || (trimmed.len() >= 9
            && trimmed.as_bytes().get(4) == Some(&b'.')
            && trimmed[..4].chars().all(|c| c.is_ascii_digit()))
    {
        "arxiv"
    } else {
        "semantic"
    }
}

async fn get_paper_by_id(
    paper_id: &str,
    source_override: Option<&str>,
    s2_key: Option<&str>,
) -> std::result::Result<PaperSummary, String> {
    let src = source_override.unwrap_or_else(|| detect_source_for_id(paper_id));
    match src {
        "arxiv" => {
            let raw = paper_id.trim();
            let clean = if raw.to_ascii_lowercase().starts_with("arxiv:") {
                &raw[6..]
            } else {
                raw
            };
            let url = format!(
                "https://export.arxiv.org/api/query?id_list={}",
                urlencode(clean)
            );
            let xml = http_get_text(&url, &[]).await?;
            parse_arxiv_atom(&xml)
                .into_iter()
                .next()
                .ok_or_else(|| format!("arXiv paper not found: {clean}"))
        }
        "crossref" => lookup_doi(paper_id).await,
        "pubmed" => {
            let id = paper_id.trim();
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Expected numeric PMID".into());
            }
            search_europe_pmc(&format!("EXT_ID:{id} AND SRC:MED"), None, 1)
                .await?
                .into_iter()
                .find(|paper| paper.id == id)
                .ok_or_else(|| format!("PMID {id} not found"))
        }
        "semantic" => fetch_semantic(paper_id, s2_key).await,
        "openalex" => {
            let clean = paper_id
                .trim()
                .rsplit('/')
                .next()
                .unwrap_or(paper_id.trim());
            let url = format!("https://api.openalex.org/works/{}", urlencode(clean));
            let val = http_get_json(&url, &[]).await?;
            Ok(parse_openalex_work(&val))
        }
        other => Err(format!("Unsupported source: {other}")),
    }
}
async fn fetch_semantic(
    paper_id: &str,
    s2_key: Option<&str>,
) -> std::result::Result<PaperSummary, String> {
    let url = format!(
                "https://api.semanticscholar.org/graph/v1/paper/{}?fields=paperId,title,authors,year,venue,citationCount,externalIds,url,openAccessPdf,abstract",
                urlencode(&semantic_id(paper_id))
            );
    let headers: Vec<(&str, &str)> = s2_key.map(|k| vec![("x-api-key", k)]).unwrap_or_default();
    let val = http_get_json(&url, &headers).await?;
    Ok(parse_s2_paper(&val))
}

async fn get_s2_graph(
    paper_id: &str,
    edge: &str,
    max_results: usize,
    s2_key: Option<&str>,
) -> std::result::Result<Vec<PaperSummary>, String> {
    let nested_key = if edge == "citations" {
        "citingPaper"
    } else {
        "citedPaper"
    };
    let url = format!(
        "https://api.semanticscholar.org/graph/v1/paper/{}/{}?limit={}&fields=paperId,title,authors,year,venue,citationCount,externalIds,url",
        urlencode(&semantic_id(paper_id)),
        edge,
        max_results
    );
    let headers: Vec<(&str, &str)> = s2_key.map(|k| vec![("x-api-key", k)]).unwrap_or_default();
    let val = http_get_json(&url, &headers).await?;
    let papers = val
        .get("data")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|row| row.get(nested_key))
                .map(parse_s2_paper)
                .filter(|p| !p.title.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(papers)
}

fn schema_for<T: JsonSchema>() -> Value {
    let schema = schemars::schema_for!(T);
    let mut value = serde_json::to_value(schema).unwrap_or_else(|_| json!({"type": "object"}));
    if let Some(obj) = value.as_object_mut() {
        obj.remove("$schema");
    }
    value
}

fn tools_list() -> Value {
    json!([
        {
            "name": "search_papers",
            "description": "Search academic papers across open HTTP APIs (arxiv, openalex, semantic, crossref, europe_pmc, dblp). Omit source to query core open sources.",
            "inputSchema": schema_for::<SearchPapersArgs>()
        },
        {
            "name": "search_by_author",
            "description": "Search academic papers by author name across OpenAlex, Semantic Scholar or arXiv.",
            "inputSchema": schema_for::<SearchByAuthorArgs>()
        },
        {
            "name": "get_paper",
            "description": "Get detailed metadata for a paper by arXiv ID, DOI, OpenAlex ID, or Semantic Scholar ID.",
            "inputSchema": schema_for::<GetPaperArgs>()
        },
        {
            "name": "lookup_by_doi",
            "description": "Resolve a DOI to full paper metadata via Crossref.",
            "inputSchema": schema_for::<LookupByDoiArgs>()
        },
        {
            "name": "get_citations",
            "description": "List papers that cite a given paper (via Semantic Scholar Graph API).",
            "inputSchema": schema_for::<CitationArgs>()
        },
        {
            "name": "get_references",
            "description": "List papers referenced by a given paper (via Semantic Scholar Graph API).",
            "inputSchema": schema_for::<CitationArgs>()
        },
        {
            "name": "list_sources",
            "description": "List the pure-HTTP research sources available in this Cloudflare Worker deployment.",
            "inputSchema": schema_for::<ListSourcesArgs>()
        }
    ])
}

fn tool_ok(value: &Value) -> Value {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_err(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true
    })
}

async fn call_tool(name: &str, args: Value, env: &Env) -> Value {
    let s2_key = env_var(env, "SEMANTIC_SCHOLAR_API_KEY");
    let s2_ref = s2_key.as_deref();

    match name {
        "search_papers" => {
            let Ok(a) = serde_json::from_value::<SearchPapersArgs>(args) else {
                return tool_err("invalid arguments for search_papers");
            };
            let max_results = a.max_results.unwrap_or(10).clamp(1, 50);
            let sources: Vec<&str> = match a.source.as_deref() {
                Some(s) if !s.is_empty() && s != "all" => vec![s],
                _ => vec!["arxiv", "openalex", "crossref"],
            };
            let years = if let Some(y) = &a.year {
                let (start, end) = y.split_once('-').unwrap_or((y, y));
                match (start.parse::<u32>(), end.parse::<u32>()) {
                    (Ok(lo), Ok(hi)) if 1000 <= lo && lo <= hi && hi <= 9999 => Some(lo..=hi),
                    _ => return tool_err("Expected a year or year range"),
                }
            } else {
                None
            };
            let mut all_papers = Vec::new();
            let mut errors = Vec::new();
            let sources_len = sources.len();
            for src in sources {
                let res = match src {
                    "arxiv" => search_arxiv(&a.query, years.as_ref(), max_results).await,
                    "openalex" => search_openalex(&a.query, max_results, a.year.as_deref()).await,
                    "semantic" => {
                        search_semantic(&a.query, max_results, a.year.as_deref(), s2_ref).await
                    }
                    "crossref" => search_crossref(&a.query, years.as_ref(), max_results).await,
                    "europe_pmc" | "pubmed" => {
                        search_europe_pmc(&a.query, years.as_ref(), max_results).await
                    }
                    "dblp" => search_dblp(&a.query, years.as_ref(), max_results).await,
                    other => Err(format!("unsupported worker source: {other}")),
                };
                match res {
                    Ok(mut p) => all_papers.append(&mut p),
                    Err(e) => errors.push(json!({ "source": src, "error": e })),
                }
            }
            if errors.len() == sources_len {
                return tool_err(Value::Array(errors).to_string());
            }
            if let Some(range) = years {
                all_papers.retain(|p| p.year.is_some_and(|year| range.contains(&year)));
            }
            tool_ok(&json!({
                "query": a.query,
                "count": all_papers.len(),
                "papers": all_papers,
                "errors": errors
            }))
        }
        "search_by_author" => {
            let Ok(a) = serde_json::from_value::<SearchByAuthorArgs>(args) else {
                return tool_err("invalid arguments for search_by_author");
            };
            let max_results = a.max_results.unwrap_or(10).clamp(1, 50);
            let sources: Vec<&str> = match a.source.as_deref() {
                Some(s) if !s.is_empty() => vec![s],
                _ => vec!["openalex", "arxiv"],
            };
            let mut papers = Vec::new();
            let mut errors = Vec::new();
            let sources_len = sources.len();
            for src in sources {
                let res = match src {
                    "openalex" => search_openalex_author(&a.author, max_results).await,
                    "arxiv" => search_arxiv_author(&a.author, max_results).await,

                    "semantic" => search_semantic_author(&a.author, max_results, s2_ref).await,
                    other => Err(format!("unsupported author source: {other}")),
                };
                match res {
                    Ok(mut p) => papers.append(&mut p),
                    Err(e) => errors.push(json!({ "source": src, "error": e })),
                }
            }
            if errors.len() == sources_len {
                return tool_err(Value::Array(errors).to_string());
            }
            tool_ok(&json!({
                "author": a.author,
                "count": papers.len(),
                "papers": papers,
                "errors": errors
            }))
        }
        "get_paper" => {
            let Ok(a) = serde_json::from_value::<GetPaperArgs>(args) else {
                return tool_err("invalid arguments for get_paper");
            };
            match get_paper_by_id(&a.paper_id, a.source.as_deref(), s2_ref).await {
                Ok(p) => tool_ok(&json!(p)),
                Err(e) => tool_err(e),
            }
        }
        "lookup_by_doi" => {
            let Ok(a) = serde_json::from_value::<LookupByDoiArgs>(args) else {
                return tool_err("invalid arguments for lookup_by_doi");
            };
            match lookup_doi(&a.doi).await {
                Ok(p) => tool_ok(&json!(p)),
                Err(e) => tool_err(e),
            }
        }
        "get_citations" => {
            let Ok(a) = serde_json::from_value::<CitationArgs>(args) else {
                return tool_err("invalid arguments for get_citations");
            };
            let limit = a.max_results.unwrap_or(20).clamp(1, 100);
            match get_s2_graph(&a.paper_id, "citations", limit, s2_ref).await {
                Ok(papers) => tool_ok(&json!({
                    "paper_id": a.paper_id,
                    "count": papers.len(),
                    "citations": papers
                })),
                Err(e) => tool_err(e),
            }
        }
        "get_references" => {
            let Ok(a) = serde_json::from_value::<CitationArgs>(args) else {
                return tool_err("invalid arguments for get_references");
            };
            let limit = a.max_results.unwrap_or(20).clamp(1, 100);
            match get_s2_graph(&a.paper_id, "references", limit, s2_ref).await {
                Ok(papers) => tool_ok(&json!({
                    "paper_id": a.paper_id,
                    "count": papers.len(),
                    "references": papers
                })),
                Err(e) => tool_err(e),
            }
        }
        "list_sources" => tool_ok(&json!({
            "runtime": "cloudflare-workers",
            "sources": [
                { "id": "arxiv", "name": "arXiv", "capabilities": ["search", "author", "get_paper"] },
                { "id": "openalex", "name": "OpenAlex", "capabilities": ["search", "author", "get_paper"] },
                { "id": "semantic", "name": "Semantic Scholar", "capabilities": ["search", "author", "get_paper", "citations", "references"] },
                { "id": "crossref", "name": "Crossref", "capabilities": ["search", "doi", "get_paper"] },
                { "id": "europe_pmc", "name": "Europe PMC / PubMed", "capabilities": ["search"] },
                { "id": "dblp", "name": "DBLP", "capabilities": ["search"] }
            ],
            "note": "Local PDF downloads, poppler text extraction, Zotero sync, and the full 32+ source suite are available in the native research-master CLI and MCP server."
        })),
        _ => tool_err(format!("unknown tool: {name}")),
    }
}

fn cors(mut resp: Response) -> WorkerResult<Response> {
    let h = resp.headers_mut();
    h.set("Vary", "Origin")?;
    h.set("Access-Control-Allow-Methods", "GET, POST, OPTIONS")?;
    h.set(
        "Access-Control-Allow-Headers",
        "Content-Type, Authorization, Mcp-Session-Id, MCP-Protocol-Version",
    )?;
    Ok(resp)
}

fn json_response(value: &Value, status: u16) -> WorkerResult<Response> {
    let resp = Response::from_json(value)?.with_status(status);
    cors(resp)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn authorized(req: &Request, env: &Env) -> bool {
    let Some(expected) = env_var(env, "MCP_API_KEY") else {
        return false;
    };
    let Ok(Some(header)) = req.headers().get("Authorization") else {
        return false;
    };
    let Some(token) = header.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(token.as_bytes(), expected.as_bytes())
}

async fn handle_one(payload: Value, env: &Env) -> Value {
    let id = payload.get("id").cloned().unwrap_or(Value::Null);
    let method = payload.get("method").and_then(Value::as_str).unwrap_or("");
    let params = payload.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => {
            let protocol = DEFAULT_PROTOCOL_VERSION;
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": protocol,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
                    "instructions": "Academic literature search, DOI lookup, and citation graph MCP server running on Cloudflare Workers (pure HTTP APIs). For local PDF downloads and poppler extraction, use the native research-master CLI."
                }
            })
        }
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": tools_list() }
        }),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let result = call_tool(name, args, env).await;
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {method}") }
        }),
    }
}

fn valid_rpc(payload: &Value) -> bool {
    payload.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
        && payload.get("method").is_some_and(Value::is_string)
        && payload.get("params").is_none_or(Value::is_object)
        && payload
            .get("id")
            .is_none_or(|v| v.is_string() || v.is_i64() || v.is_u64())
}

#[worker::event(fetch)]
async fn main(mut req: Request, env: Env, _ctx: Context) -> WorkerResult<Response> {
    let path = req.path();
    if let Some(origin) = req.headers().get("Origin")? {
        if origin != req.url()?.origin().ascii_serialization() {
            return Response::error("Origin not allowed", 403);
        }
    }
    if let Some(version) = req.headers().get("MCP-Protocol-Version")? {
        if version != DEFAULT_PROTOCOL_VERSION {
            return Response::error("Unsupported MCP version", 400);
        }
    }
    if req.method() == Method::Options {
        return cors(Response::empty()?.with_status(204));
    }
    if path == "/health" {
        return json_response(
            &json!({
                "status": "ok",
                "service": SERVER_NAME,
                "version": SERVER_VERSION,
                "transport": "streamable-http",
                "runtime": "cloudflare-workers"
            }),
            200,
        );
    }
    if path != "/mcp" && !path.starts_with("/mcp/") {
        return cors(Response::error("Not found", 404)?);
    }
    if req.method() != Method::Post {
        return cors(Response::error("Use POST for Streamable HTTP MCP", 405)?);
    }
    if !authorized(&req, &env) {
        return cors(Response::error("Unauthorized", 401)?);
    }

    let payload: Value = match req.json().await {
        Ok(v) => v,
        Err(e) => {
            return json_response(
                &json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                }),
                400,
            );
        }
    };

    if !valid_rpc(&payload) {
        return cors(Response::from_json(&json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid Request"}}))?.with_status(400));
    }
    if payload.get("id").is_none() {
        return cors(Response::empty()?.with_status(202));
    }
    let response = handle_one(payload, &env).await;
    if response.is_null() {
        cors(Response::empty()?.with_status(202))
    } else {
        json_response(&response, 200)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rpc_before_dispatch() {
        let ping = json!({"jsonrpc":"2.0","method":"ping"});
        assert!(valid_rpc(&ping));
        for invalid in [
            json!([]),
            json!([ping]),
            json!(42),
            json!({"jsonrpc":"2.0","method":"ping","id":[]}),
            json!({"jsonrpc":"2.0","method":"ping","params":42}),
        ] {
            assert!(!valid_rpc(&invalid));
        }
    }

    #[test]
    fn normalize_paper_ids() {
        assert_eq!(arxiv_base("solv-int/9701001v2"), "solv-int/9701001");
        assert_eq!(semantic_id("hep-th/9901001"), "ARXIV:hep-th/9901001");
        assert_eq!(semantic_id("12345678"), "PMID:12345678");
        for doi in ["10.1/abc", "doi:10.1/abc", "https://doi.org/10.1/abc"] {
            assert_eq!(semantic_id(doi), "DOI:10.1/abc");
        }
        assert_eq!(semantic_id("ABCDEF1234"), "ABCDEF1234");
    }

    #[test]
    fn landing_pages_are_not_pdf_links() {
        let mut work = json!({"open_access":{"oa_url":"https://example.org/article"}});
        assert!(parse_openalex_work(&work).pdf_url.is_none());
        work["primary_location"] = json!({"pdf_url":"https://example.org/paper.pdf"});
        assert_eq!(
            parse_openalex_work(&work).pdf_url.as_deref(),
            Some("https://example.org/paper.pdf")
        );
    }

    #[test]
    fn detects_paper_id_sources() {
        assert_eq!(detect_source_for_id("2301.12345"), "arxiv");
        assert_eq!(detect_source_for_id("arXiv:2301.12345"), "arxiv");
        assert_eq!(detect_source_for_id("10.1038/nature12373"), "crossref");
        assert_eq!(detect_source_for_id("12345678"), "pubmed");
        assert_eq!(detect_source_for_id("W2741809807"), "openalex");
    }

    #[test]
    fn filter_before_source_limits() {
        let range = 2023..=2024;
        assert_eq!(
            arxiv_query("rust", Some(&range)),
            "(all:rust) AND submittedDate:[202301010000 TO 202412312359]"
        );
        assert_eq!(
            europe_pmc_query("one OR two", Some(&range)),
            "(one OR two) AND PUB_YEAR:[2023 TO 2024]"
        );
        assert!(crossref_url("rust", Some(&range), 1)
            .contains("filter=from-pub-date:2023-01-01,until-pub-date:2024-12-31"));
        let page = json!({"result":{"hits":{"hit":[{"info":{"year":"2022"}},{"info":{"year":"2024"}},{"info":{"year":"2023"}}]}}});
        let matches = dblp_page(&page, Some(&range), 1);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].year, Some(2024));
        assert_eq!(dblp_page(&page, None, 1)[0].year, Some(2022));
    }

    #[test]
    fn dblp_single_hit_is_parsed_and_counted() {
        let page =
            json!({"result":{"hits":{"@total":"1","hit":{"info":{"key":"single","year":"2024"}}}}});
        let papers = dblp_page(&page, None, 1);
        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].id, "single");
        assert_eq!(dblp_next_offset(&page, 0, 1).unwrap(), None);
        assert_eq!(
            dblp_next_offset(&json!({"result":{"hits":{"@total":0}}}), 0, 1).unwrap(),
            None
        );
    }

    #[test]
    fn dblp_stops_at_computed_window() {
        let page = json!({"result":{"hits":{"@first":1,"@computed":"2","@total":"50","hit":[{"info":{"year":"2023"}}]}}});
        assert_eq!(dblp_next_offset(&page, 1, 1).unwrap(), None);
    }

    #[test]
    fn dblp_continues_past_nonmatching_page() {
        let years = Some(&(2024..=2024));
        let first =
            json!({"result":{"hits":{"@first":"0","@total":"2","hit":[{"info":{"year":"2023"}}]}}});
        let second =
            json!({"result":{"hits":{"@first":"1","@total":"2","hit":[{"info":{"year":"2024"}}]}}});
        assert!(dblp_page(&first, years, 1).is_empty());
        assert_eq!(dblp_next_offset(&first, 0, 1).unwrap(), Some(1));
        assert!(dblp_next_offset(&first, 1, 1).is_err());
        assert_eq!(dblp_page(&second, years, 1)[0].year, Some(2024));
        assert_eq!(dblp_next_offset(&second, 1, 1).unwrap(), None);
    }

    #[test]
    fn parses_arxiv_atom_entry() {
        let xml = r#"<feed xmlns:arxiv="http://arxiv.org/schemas/atom"><entry><arxiv:doi>10.1234/a&amp;b</arxiv:doi><id>http://arxiv.org/abs/2301.12345v1</id><title>Test &amp; Paper &#35;1</title><summary>Abstract text</summary><published>2023-01-30T00:00:00Z</published><author><name>Ada Lovelace</name></author></entry></feed>"#;
        let papers = parse_arxiv_atom(xml);
        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].id, "2301.12345");
        assert_eq!(papers[0].title, "Test & Paper #1");
        assert_eq!(papers[0].authors, vec!["Ada Lovelace"]);
        assert_eq!(papers[0].year, Some(2023));
        assert_eq!(papers[0].doi.as_deref(), Some("10.1234/a&b"));
    }
}

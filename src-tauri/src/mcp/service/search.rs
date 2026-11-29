use super::{request_secrets::SavedRequestFields, *};
use futures_util::TryStreamExt;
use std::{
    cmp::{Ordering, Reverse},
    collections::BinaryHeap,
};

#[derive(FromRow)]
struct SearchRow {
    id: String,
    title: String,
    content: String,
    detail: String,
    context: String,
    headers: String,
    sensitive_query_params: String,
    tags: String,
    created_at: i64,
    updated_at: i64,
    pinned: i64,
    author: String,
}

impl SearchRow {
    fn summary(&self, resource: ResourceType) -> String {
        let summary = match resource {
            ResourceType::PromptTemplates if !self.detail.trim().is_empty() => &self.detail,
            ResourceType::ApiRequests => {
                return truncate(&format!("{} {}", self.detail, self.content))
            }
            _ => &self.content,
        };
        truncate(summary)
    }

    fn score(&self, resource: ResourceType, query: Option<&str>, tags: &[String]) -> Option<i64> {
        let Some(query) = query else {
            return Some(1);
        };
        let title = self.title.to_lowercase();
        let tags = tags.join(" ");
        let text = match resource {
            ResourceType::Notes => format!("{}\n{}\n{tags}", self.title, self.content),
            ResourceType::Snippets | ResourceType::PromptTemplates => format!(
                "{}\n{}\n{}\n{}\n{tags}",
                self.title, self.detail, self.context, self.content
            ),
            ResourceType::ApiRequests => format!(
                "{}\n{}\n{}\n{}\n{}",
                self.title,
                self.detail,
                self.content,
                self.context,
                parse_json(&self.headers, json!([]))
            ),
        };

        let mut score = 0;
        if title == query {
            score += 120;
        } else if title.contains(query) {
            score += 80;
        }
        if tags.split_whitespace().any(|tag| tag == query) {
            score += 60;
        } else if tags.contains(query) {
            score += 40;
        }
        if text.to_lowercase().contains(query) {
            score += 20;
        }
        (score > 0).then_some(score)
    }
}

fn truncate(value: &str) -> String {
    let mut chars = value.trim().chars();
    let truncated: String = chars.by_ref().take(220).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

struct SearchHit {
    resource: &'static str,
    id: String,
    title: String,
    summary: String,
    tags: Value,
    created_at: i64,
    updated_at: i64,
    score: i64,
    time_rank: (Reverse<i64>, i64),
    relevance_rank: Reverse<i64>,
    pinned_rank: Reverse<i64>,
    author: String,
    legacy_updated_rank: Reverse<i64>,
}

impl SearchHit {
    fn into_result(self) -> Value {
        json!({
            "type": self.resource,
            "id": self.id,
            "title": self.title,
            "summary": self.summary,
            "tags": self.tags,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "score": self.score,
        })
    }
}

impl Ord for SearchHit {
    fn cmp(&self, other: &Self) -> Ordering {
        self.relevance_rank
            .cmp(&other.relevance_rank)
            .then_with(|| self.time_rank.cmp(&other.time_rank))
            .then_with(|| self.resource.cmp(other.resource))
            .then_with(|| self.title.cmp(&other.title))
            // The previous stable sort used the resource's list order to break exact ties.
            .then_with(|| self.pinned_rank.cmp(&other.pinned_rank))
            .then_with(|| self.author.cmp(&other.author))
            .then_with(|| self.legacy_updated_rank.cmp(&other.legacy_updated_rank))
            .then_with(|| self.id.cmp(&other.id))
    }
}

impl PartialOrd for SearchHit {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for SearchHit {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for SearchHit {}

fn search_sql(resource: ResourceType, expose_secrets: bool) -> String {
    // These projections match the fields used for scoring and summaries. In particular,
    // snippets retain the same fragment ordering used when fetching a full record.
    let fields = match resource {
        ResourceType::Notes => "title, content, pinned, '' AS author, '' AS detail, '' AS context, '[]' AS headers, COALESCE(tags, '[]') AS tags",
        ResourceType::Snippets => r#"title, content, 0 AS pinned, '' AS author, CASE WHEN $2 THEN description ELSE '' END AS detail,
            CASE WHEN $2 THEN COALESCE((
                SELECT group_concat(text, char(10)) FROM (
                    SELECT name || char(10) || content || char(10) || language AS text
                    FROM snippet_fragments WHERE snippet_id = snippets.id
                    ORDER BY sort_order, created_at
                )
            ), '') ELSE '' END AS context, '[]' AS headers, tags"#,
        ResourceType::PromptTemplates => "name AS title, prompt AS content, 0 AS pinned, author, description AS detail, CASE WHEN $2 THEN category ELSE '' END AS context, '[]' AS headers, tags",
        ResourceType::ApiRequests => "name AS title, url AS content, 0 AS pinned, '' AS author, method AS detail, CASE WHEN $2 THEN body ELSE '' END AS context, CASE WHEN $2 THEN headers ELSE '[]' END AS headers, '[]' AS tags",
    };
    let query_names = match resource {
        ResourceType::ApiRequests => "sensitive_query_params",
        _ => "'[]'",
    };
    let filter = if resource == ResourceType::ApiRequests && !expose_secrets {
        // A raw SQL search would let a hidden value affect whether a request matched.
        "deleted_at IS NULL AND $1 IS NOT NULL".to_owned()
    } else {
        resource_filter(resource)
    };
    format!(
        "SELECT id, created_at, updated_at, {fields}, {query_names} AS sensitive_query_params FROM {table}
         WHERE ({filter})
         AND ($3 IS NULL OR created_at >= $3) AND ($4 IS NULL OR created_at <= $4)
         AND ($5 IS NULL OR updated_at >= $5) AND ($6 IS NULL OR updated_at <= $6)",
        table = resource_table(resource),
    )
}

impl DevdrivrMcpService {
    pub(super) async fn search_resources(&self, args: SearchArgs) -> McpResult {
        let limit = normalize_limit(args.limit)?;
        let resource_types = self.readable_resource_types(args.types).await?;
        let required_tags = normalize_tags(args.tags);
        let sort = args.sort.unwrap_or(SearchSort::Relevance);
        let pattern = like_pattern(args.query.as_deref());
        let query = args
            .query
            .as_deref()
            .map(str::trim)
            .filter(|query| !query.is_empty())
            .map(str::to_lowercase);
        let public_query = args
            .query
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let expose_secrets = self.settings.read().await.api_requests_expose_secrets;
        let mut hits = BinaryHeap::<SearchHit>::with_capacity(limit);
        let mut total_matches = 0;

        for resource in resource_types {
            let sql = search_sql(resource, expose_secrets);
            let mut rows = sqlx::query_as::<_, SearchRow>(&sql)
                .bind(&pattern)
                .bind(query.is_some())
                .bind(args.created_after)
                .bind(args.created_before)
                .bind(args.updated_after)
                .bind(args.updated_before)
                .fetch(&self.pool);
            while let Some(mut row) = rows.try_next().await.map_err(db_error)? {
                if resource == ResourceType::ApiRequests && !expose_secrets {
                    let fields = SavedRequestFields::read(
                        &row.content,
                        &row.headers,
                        &row.sensitive_query_params,
                        false,
                    );
                    if !public_query.is_empty()
                        && !fields.matches(&row.title, &row.detail, &row.context, &public_query)
                    {
                        continue;
                    }
                    row.content = fields.url;
                    row.headers = fields.headers.to_string();
                }
                let tags = parse_json(&row.tags, json!([]));
                let normalized_tags: Vec<String> = tags
                    .as_array()
                    .filter(|_| query.is_some() || !required_tags.is_empty())
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|tag| tag.trim().to_lowercase())
                    .filter(|tag| !tag.is_empty())
                    .collect();
                if !required_tags
                    .iter()
                    .all(|tag| normalized_tags.contains(tag))
                {
                    continue;
                }
                let Some(score) = row.score(resource, query.as_deref(), &normalized_tags) else {
                    continue;
                };

                let time_rank = match sort {
                    SearchSort::Relevance | SearchSort::UpdatedDesc => (Reverse(row.updated_at), 0),
                    SearchSort::UpdatedAsc => (Reverse(0), row.updated_at),
                    SearchSort::CreatedDesc => (Reverse(row.created_at), 0),
                    SearchSort::CreatedAsc => (Reverse(0), row.created_at),
                };
                let relevance_rank = Reverse(if matches!(sort, SearchSort::Relevance) {
                    score
                } else {
                    0
                });
                let hit = SearchHit {
                    resource: resource.key(),
                    summary: row.summary(resource),
                    id: row.id,
                    title: row.title,
                    tags,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                    score,
                    time_rank,
                    relevance_rank,
                    pinned_rank: Reverse(row.pinned),
                    author: row.author,
                    legacy_updated_rank: Reverse(if resource == ResourceType::ApiRequests {
                        0
                    } else {
                        row.updated_at
                    }),
                };
                total_matches += 1;

                // Keep only the best results while counting every match. The heap root
                // is the worst retained hit, including the old stable database tie order.
                if hits.len() < limit {
                    hits.push(hit);
                } else if let Some(mut worst) = hits.peek_mut() {
                    if hit < *worst {
                        *worst = hit;
                    }
                }
            }
        }

        let results: Vec<_> = hits
            .into_sorted_vec()
            .into_iter()
            .map(SearchHit::into_result)
            .collect();
        to_json_text(json!({
            "results": results,
            "count": results.len(),
            "totalMatches": total_matches,
            "limit": limit,
        }))
    }
}

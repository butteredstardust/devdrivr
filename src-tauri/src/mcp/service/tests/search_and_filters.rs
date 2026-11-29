use super::*;

async fn service() -> DevdrivrMcpService {
    service_with(all_permissions(resource_permissions(
        true, true, true, true,
    )))
    .await
}

fn args<T: serde::de::DeserializeOwned>(value: Value) -> Parameters<T> {
    Parameters(serde_json::from_value(value).unwrap())
}

#[tokio::test]
async fn search_keeps_exact_counts_and_prior_ranking_with_a_small_limit() {
    let service = service().await;
    sqlx::query(
        "WITH RECURSIVE seq(n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM seq WHERE n < 128)
         INSERT INTO notes (id, title, content, tags, color, pinned, popped_out, created_at, updated_at)
         SELECT printf('match-%03d', n), 'Other', 'rust ' || printf('%04096d', n),
                '[\" Main \", \"Docs\"]', 'yellow', 0, 0, n, n FROM seq",
    )
    .execute(&service.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO notes (id, title, content, tags, color, pinned, popped_out, created_at, updated_at)
         VALUES ('exact', 'Rust', '', '[\"Main\", \"docs\"]', 'yellow', 0, 0, 40, 42),
                ('pinned', 'Rust', '', '[\"main\", \"docs\"]', 'yellow', 1, 0, 40, 42),
                ('filtered', 'Rust', '', '[\"extra\"]', 'yellow', 1, 0, 40, 43)",
    )
    .execute(&service.pool)
    .await
    .unwrap();

    for (sort, expected, score) in [
        ("relevance", "pinned", 140),
        ("updatedDesc", "match-128", 20),
        ("updatedAsc", "match-001", 20),
        ("createdDesc", "match-128", 20),
        ("createdAsc", "match-001", 20),
    ] {
        let payload = result_json(
            &service
                .search(args(
                    json!({"query": "RUST", "tags": ["main", "docs"], "limit": 1, "sort": sort}),
                ))
                .await
                .unwrap(),
        );
        assert_eq!(payload["count"], 1);
        assert_eq!(payload["totalMatches"], 130);
        assert_eq!(payload["results"][0]["id"], expected);
        assert_eq!(payload["results"][0]["score"], score);
    }

    let payload = result_json(&service.search(args(json!({
        "query": "rust", "tags": ["main"], "limit": 2, "createdAfter": 40, "createdBefore": 40,
        "updatedAfter": 42, "updatedBefore": 42
    }))).await.unwrap());
    assert_eq!(payload["totalMatches"], 2);
    assert_eq!(payload["results"][0]["id"], "pinned");
    assert_eq!(payload["results"][1]["id"], "exact");
}

#[tokio::test]
async fn search_preserves_cross_resource_summaries_and_read_permissions() {
    let service = service().await;
    service.prompt_templates_create(args(json!({
        "name": "Rust", "category": "productivity", "description": "Template summary", "prompt": "Prompt body"
    }))).await.unwrap();
    service
        .api_requests_create(args(json!({
            "name": "Rust", "method": "GET", "url": "https://example.test/resource"
        })))
        .await
        .unwrap();
    let search = || service.search(args(json!({"query": "Rust", "limit": 2})));
    let matches = result_json(&search().await.unwrap());
    assert_eq!(matches["totalMatches"], 2);
    let summaries = matches["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["summary"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(summaries.contains(&"Template summary"));
    assert!(summaries.contains(&"GET https://example.test/resource"));

    service.settings.write().await.permissions.api_requests.read = false;
    let matches = result_json(&search().await.unwrap());
    assert_eq!(matches["totalMatches"], 1);
    assert_eq!(matches["results"][0]["type"], "promptTemplates");
}

#[tokio::test]
async fn task_filters_use_inclusive_dates_and_page_only_matching_notes() {
    let service = service().await;
    let today: String = sqlx::query_scalar("SELECT date('now', 'localtime')")
        .fetch_one(&service.pool)
        .await
        .unwrap();

    for (title, status, priority, due, folder, tag) in [
        (
            "first",
            Some("todo"),
            Some("high"),
            Some("2000-01-01"),
            "Work",
            "project",
        ),
        (
            "second",
            Some("in_progress"),
            Some("high"),
            Some("2000-01-02"),
            "Work",
            "project",
        ),
        (
            "completed",
            Some("done"),
            Some("high"),
            Some("2000-01-01"),
            "Work",
            "project",
        ),
        (
            "other priority",
            Some("todo"),
            Some("low"),
            Some("2000-01-01"),
            "Work",
            "project",
        ),
        (
            "today",
            Some("todo"),
            Some("high"),
            Some(today.as_str()),
            "Work",
            "project",
        ),
        (
            "undated",
            Some("todo"),
            Some("high"),
            None,
            "Work",
            "project",
        ),
        ("plain note", None, None, None, "Work", "project"),
        (
            "other folder",
            Some("todo"),
            Some("high"),
            Some("2000-01-01"),
            "Personal",
            "project",
        ),
        (
            "other tag",
            Some("todo"),
            Some("high"),
            Some("2000-01-01"),
            "Work",
            "other",
        ),
    ] {
        service
            .notes_create(args(json!({
                "title": title, "taskStatus": status, "taskPriority": priority, "taskDueDate": due,
                "folder": folder, "tags": [tag]
            })))
            .await
            .unwrap();
    }

    let overdue = result_json(
        &service
            .notes_list(args(json!({
                "folder": "Work", "tag": "project", "taskPriority": "high", "overdue": true
            })))
            .await
            .unwrap(),
    );
    assert_eq!(overdue["total"], 2);

    let mut filters = json!({
        "folder": "Work", "tag": "project", "taskPriority": "high", "overdue": true,
        "taskDueFrom": "2000-01-01", "taskDueThrough": "2000-01-02", "limit": 1
    });
    let first = result_json(&service.notes_list(args(filters.clone())).await.unwrap());
    assert_eq!(first["total"], 2);
    assert_eq!(first["hasMore"], true);
    assert_eq!(first["notes"][0]["taskPriority"], "high");
    assert!(first["notes"][0].get("content").is_none());
    filters["cursor"] = first["nextCursor"].clone();
    let second = result_json(&service.notes_list(args(filters.clone())).await.unwrap());
    assert_ne!(first["notes"][0]["id"], second["notes"][0]["id"]);
    assert_eq!(second["total"], 2);
    assert_eq!(second["hasMore"], false);

    filters["cursor"] = Value::Null;
    filters["taskStatus"] = json!("in_progress");
    filters["includeContent"] = json!(true);
    let scoped = result_json(&service.notes_list(args(filters.clone())).await.unwrap());
    assert_eq!(scoped["total"], 1);
    assert_eq!(scoped["notes"][0]["title"], "second");
    assert_eq!(scoped["notes"][0]["taskDueDate"], "2000-01-02");

    for (value, field) in [
        (json!({"taskDueFrom": "2024-02-30"}), "taskDueFrom"),
        (json!({"taskDueThrough": "2024-2-001"}), "taskDueThrough"),
        (
            json!({"taskDueFrom": "2024-02-29", "taskDueThrough": "2024-02-28"}),
            "taskDueThrough",
        ),
        (json!({"taskStatus": "unknown"}), "taskStatus"),
    ] {
        let error = service.notes_list(args(value)).await.unwrap_err();
        assert_eq!(error.data.unwrap()["argument"], field);
    }

    let undated = result_json(
        &service
            .notes_list(args(json!({"query": "plain note"})))
            .await
            .unwrap(),
    );
    assert_eq!(undated["notes"][0]["taskStatus"], Value::Null);
    assert_eq!(undated["notes"][0]["taskPriority"], Value::Null);
    assert_eq!(undated["notes"][0]["taskDueDate"], Value::Null);
}

#[tokio::test]
async fn snippet_favorites_include_legacy_tags_and_explicit_changes_take_precedence() {
    let service = service().await;
    let modern = result_json(
        &service
            .snippets_create(args(json!({"title": "Pinned", "favorite": true})))
            .await
            .unwrap(),
    );
    let legacy = result_json(
        &service
            .snippets_create(args(
                json!({"title": "Legacy", "tags": [LEGACY_FAVORITE_TAG, "keep"]}),
            ))
            .await
            .unwrap(),
    );
    service
        .snippets_create(args(json!({"title": "Other"})))
        .await
        .unwrap();
    assert_eq!(modern["record"]["favorite"], true);
    assert_eq!(legacy["record"]["favorite"], true);

    let favorites = || service.snippets_list(args(json!({"favorite": true})));
    assert_eq!(result_json(&favorites().await.unwrap())["total"], 2);
    let updated = result_json(&service.snippets_update(args(json!({
        "id": legacy["id"], "expectedUpdatedAt": legacy["record"]["updatedAt"], "favorite": false
    }))).await.unwrap());
    assert_eq!(updated["record"]["favorite"], false);
    assert_eq!(updated["record"]["tags"], json!(["keep"]));
    assert_eq!(result_json(&favorites().await.unwrap())["total"], 1);
    let others = result_json(
        &service
            .snippets_list(args(json!({"favorite": false, "query": "legacy"})))
            .await
            .unwrap(),
    );
    assert_eq!(others["total"], 1);
    assert_eq!(others["snippets"][0]["id"], legacy["id"]);
}

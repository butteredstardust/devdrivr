use super::*;

fn args<T: serde::de::DeserializeOwned>(value: Value) -> Parameters<T> {
    Parameters(serde_json::from_value(value).unwrap())
}

#[tokio::test]
async fn credentials_are_protected_across_reads_filters_and_redacted_updates() {
    let service = service_with(all_permissions(resource_permissions(
        true, true, true, true,
    )))
    .await;
    let original_url =
        "{{baseUrl}}/pets?custom%20key=fixture%2Bquery&token=fixture-token&view=compact#summary";
    let created = result_json(
        &service
            .api_requests_create(args(json!({
                "name": "Pets", "method": "GET", "url": original_url,
                "sensitiveQueryParams": ["custom key"],
                "headers": [
                    {"key": "X-Custom", "value": "fixture-custom", "sensitive": true},
                    {"key": "authorization", "value": "fixture-bearer", "enabled": false},
                    {"key": "Accept", "value": "application/json"}
                ],
                "auth": {"type": "basic", "username": "example", "password": "fixture-auth"}
            })))
            .await
            .unwrap(),
    );
    let id = &created["id"];
    let redacted = &created["record"];
    assert_eq!(
        redacted["url"],
        "{{baseUrl}}/pets?custom%20key=***REDACTED***&token=***REDACTED***&view=compact#summary"
    );
    assert_eq!(redacted["headers"][0]["value"], REDACTED_AUTH_VALUE);
    assert_eq!(redacted["headers"][1]["value"], REDACTED_AUTH_VALUE);
    assert_eq!(redacted["headers"][1]["enabled"], false);
    assert_eq!(redacted["headers"][2]["value"], "application/json");
    assert_eq!(redacted["auth"]["password"], REDACTED_AUTH_VALUE);

    let get = result_json(
        &service
            .api_requests_get(args(json!({"id": id})))
            .await
            .unwrap(),
    );
    assert_eq!(get, *redacted);
    let multi = result_json(
        &service
            .multi_get(args(json!({"ids": [{"type":"apiRequests","id":id}]})))
            .await
            .unwrap(),
    );
    assert_eq!(multi["resources"][0]["resource"], get);
    for (query, count) in [
        ("fixture-custom", 0),
        ("fixture+query", 0),
        ("fixture%2Bquery", 0),
        ("fixture-token", 0),
        ("fixture-bearer", 0),
        ("compact", 1),
        ("application/json", 1),
    ] {
        let list = result_json(
            &service
                .api_requests_list(args(json!({"query": query})))
                .await
                .unwrap(),
        );
        assert_eq!(list["total"], count, "list query {query}");
        let search = result_json(
            &service
                .search(args(json!({"query": query, "types": ["apiRequests"]})))
                .await
                .unwrap(),
        );
        assert_eq!(search["totalMatches"], count, "search query {query}");
        assert!(!search.to_string().contains("fixture-"));
    }
    let search = result_json(
        &service
            .search(args(json!({"query": "Pets"})))
            .await
            .unwrap(),
    );
    assert_eq!(
        search["results"][0]["summary"],
        format!("GET {}", redacted["url"].as_str().unwrap())
    );

    let updated_url = redacted["url"].as_str().unwrap().replace("compact", "full");
    let updated = result_json(&service.api_requests_update(args(json!({
        "id": id, "url": updated_url, "headers": redacted["headers"], "auth": redacted["auth"],
        "expectedUpdatedAt": redacted["updatedAt"], "sensitiveQueryParams": []
    }))).await.unwrap());
    assert_eq!(updated["record"]["headers"], redacted["headers"]);
    assert_eq!(updated["record"]["auth"], redacted["auth"]);
    assert_eq!(
        updated["record"]["sensitiveQueryParams"],
        json!(["custom key"])
    );

    service.settings.write().await.api_requests_expose_secrets = true;
    let clear = result_json(
        &service
            .api_requests_get(args(json!({"id": id})))
            .await
            .unwrap(),
    );
    assert_eq!(clear["url"], original_url.replace("compact", "full"));
    assert_eq!(clear["headers"][0]["value"], "fixture-custom");
    assert_eq!(clear["headers"][1]["value"], "fixture-bearer");
    assert_eq!(clear["auth"]["password"], "fixture-auth");

    service.settings.write().await.api_requests_expose_secrets = false;
    service
        .api_requests_delete(args(json!({"id": id})))
        .await
        .unwrap();
    let trashed = result_json(
        &service
            .trash_list(args(json!({"types": ["apiRequests"]})))
            .await
            .unwrap(),
    );
    assert_eq!(trashed["trashed"][0]["url"], updated_url);
    assert!(!trashed.to_string().contains("fixture-"));
}

#[tokio::test]
async fn legacy_header_maps_are_redacted_and_unmatched_placeholders_are_rejected() {
    let service = service_with(all_permissions(resource_permissions(
        true, true, true, true,
    )))
    .await;
    let created = result_json(&service.api_requests_create(args(json!({
        "name": "Legacy", "method": "GET", "url": "https://example.test/pets?access_token=fixture-token"
    }))).await.unwrap());
    let id = &created["id"];
    sqlx::query("UPDATE api_requests SET headers = $1 WHERE id = $2")
        .bind(r#"{"Cookie": "fixture-cookie", "Accept": "text/plain"}"#)
        .bind(id.as_str().unwrap())
        .execute(&service.pool)
        .await
        .unwrap();
    let get = result_json(
        &service
            .api_requests_get(args(json!({"id": id})))
            .await
            .unwrap(),
    );
    assert_eq!(get["headers"]["Cookie"], REDACTED_AUTH_VALUE);
    assert_eq!(get["headers"]["Accept"], "text/plain");
    service
        .api_requests_update(args(json!({"id": id, "headers": get["headers"]})))
        .await
        .unwrap();

    let error = service
        .api_requests_update(args(json!({
            "id": id, "url": "https://example.test/pets?api_key=***REDACTED***"
        })))
        .await
        .unwrap_err();
    assert_eq!(error.data.unwrap()["argument"], "url");
    let after = result_json(
        &service
            .api_requests_get(args(json!({"id": id})))
            .await
            .unwrap(),
    );
    assert_eq!(after["url"], get["url"]);
    let stored: String = sqlx::query_scalar("SELECT headers FROM api_requests WHERE id = $1")
        .bind(id.as_str().unwrap())
        .fetch_one(&service.pool)
        .await
        .unwrap();
    assert!(stored.contains("fixture-cookie"));
}

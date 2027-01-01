use crate::{
    http::{ApiError, Management},
    identity::{Group, Principal},
    store::StoreError,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const USER: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const GROUP: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const ERROR: &str = "urn:ietf:params:scim:api:messages:2.0:Error";
const LIST: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
const PATCH: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
const MEDIA: &str = "application/scim+json";

pub(crate) fn router(state: Management) -> Router {
    Router::new()
        .route(
            "/v1/organizations/{org}/scim/v2/ServiceProviderConfig",
            get(configuration),
        )
        .route(
            "/v1/organizations/{org}/scim/v2/ResourceTypes",
            get(resource_types),
        )
        .route(
            "/v1/organizations/{org}/scim/v2/ResourceTypes/{id}",
            get(resource_types),
        )
        .route("/v1/organizations/{org}/scim/v2/Schemas", get(schemas))
        .route("/v1/organizations/{org}/scim/v2/Schemas/{id}", get(schemas))
        .route(
            "/v1/organizations/{org}/scim/v2/Users",
            get(list_users).post(create_user),
        )
        .route(
            "/v1/organizations/{org}/scim/v2/Users/{id}",
            get(read_user)
                .put(replace_user)
                .patch(patch_user)
                .delete(delete_user),
        )
        .route(
            "/v1/organizations/{org}/scim/v2/Groups",
            get(list_groups).post(create_group),
        )
        .route(
            "/v1/organizations/{org}/scim/v2/Groups/{id}",
            get(read_group)
                .put(replace_group)
                .patch(patch_group)
                .delete(delete_group),
        )
        .layer(DefaultBodyLimit::max(384 * 1024))
        .with_state(state)
}

#[derive(Debug)]
struct ScimError(StatusCode, &'static str, Option<&'static str>);

impl IntoResponse for ScimError {
    fn into_response(self) -> Response {
        let mut error = json!({"schemas":[ERROR], "status":self.0.as_str(), "detail":self.1});
        if let Some(kind) = self.2 {
            error["scimType"] = json!(kind);
        }
        value(self.0, error)
    }
}

impl From<ApiError> for ScimError {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::Unauthorized => {
                Self(StatusCode::UNAUTHORIZED, "Authentication required.", None)
            }
            ApiError::Forbidden | ApiError::Store(StoreError::EnterpriseInactive) => Self(
                StatusCode::FORBIDDEN,
                "Provisioning is unavailable for this organization.",
                None,
            ),
            ApiError::Store(StoreError::IdentityNotFound) => {
                Self(StatusCode::NOT_FOUND, "Resource not found.", None)
            }
            ApiError::Store(StoreError::IdentityConflict) => Self(
                StatusCode::CONFLICT,
                "Resource conflicts with the directory.",
                Some("uniqueness"),
            ),
            ApiError::Store(StoreError::InvalidIdentity) => invalid(),
            _ => Self(
                StatusCode::SERVICE_UNAVAILABLE,
                "Directory unavailable.",
                None,
            ),
        }
    }
}

fn invalid() -> ScimError {
    ScimError(
        StatusCode::BAD_REQUEST,
        "Invalid directory resource.",
        Some("invalidValue"),
    )
}

fn value(code: StatusCode, payload: Value) -> Response {
    (
        code,
        [
            (header::CONTENT_TYPE, MEDIA),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Json(payload),
    )
        .into_response()
}

fn created(location: String, payload: Value) -> Response {
    (
        [
            (header::LOCATION, location.clone()),
            (header::CONTENT_LOCATION, location),
        ],
        value(StatusCode::CREATED, payload),
    )
        .into_response()
}

fn prefix(org: &str) -> String {
    format!("/v1/organizations/{org}/scim/v2")
}

fn resource_location(org: &str, collection: &str, id: &str) -> String {
    format!("{}/{collection}/{id}", prefix(org))
}

fn user_payload(org: &str, record: &Principal) -> Value {
    let mut output = json!({
        "schemas":[USER], "id":record.id, "userName":record.user_name, "active":record.active,
        "meta": {"resourceType":"User", "location":resource_location(org, "Users", &record.id)}
    });
    if let Some(name) = &record.display_name {
        output["displayName"] = json!(name);
    }
    if let Some(id) = &record.external_id {
        output["externalId"] = json!(id);
    }
    output
}

fn group_payload(org: &str, record: &Group, include_members: bool) -> Value {
    let mut output = json!({
        "schemas":[GROUP], "id":record.id, "displayName":record.display_name,
        "meta":{"resourceType":"Group","location":resource_location(org, "Groups", &record.id)}
    });
    if include_members {
        let members = record.members.iter().map(
            |id| json!({"value":id,"type":"User","$ref":format!("{}/Users/{id}",prefix(org))}),
        );
        output["members"] = Value::Array(members.collect());
    }
    if let Some(id) = &record.external_id {
        output["externalId"] = json!(id);
    }
    output
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserBody {
    schemas: Option<Vec<String>>,
    user_name: String,
    display_name: Option<String>,
    external_id: Option<String>,
    #[serde(default = "default_active")]
    active: bool,
}

fn default_active() -> bool {
    true
}

impl UserBody {
    fn convert(self) -> Result<Principal, ScimError> {
        if self
            .schemas
            .as_ref()
            .is_some_and(|schemas| !schemas.iter().any(|s| s == USER))
        {
            return Err(invalid());
        }
        Ok(Principal {
            id: String::new(),
            user_name: self.user_name,
            display_name: self.display_name,
            external_id: self.external_id,
            active: self.active,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GroupBody {
    schemas: Option<Vec<String>>,
    display_name: String,
    external_id: Option<String>,
    #[serde(default)]
    members: Vec<Member>,
}

#[derive(Deserialize)]
struct Member {
    value: String,
}

impl GroupBody {
    fn convert(self) -> Result<Group, ScimError> {
        if self
            .schemas
            .as_ref()
            .is_some_and(|schemas| !schemas.iter().any(|s| s == GROUP))
        {
            return Err(invalid());
        }
        Ok(Group {
            id: String::new(),
            display_name: self.display_name,
            external_id: self.external_id,
            members: self.members.into_iter().map(|m| m.value).collect(),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    filter: Option<String>,
    start_index: Option<usize>,
    count: Option<usize>,
    excluded_attributes: Option<String>,
}

impl Page {
    fn include_group_members(&self) -> bool {
        !self
            .excluded_attributes
            .as_deref()
            .is_some_and(|attributes| {
                attributes
                    .split(',')
                    .any(|attribute| attribute.trim().eq_ignore_ascii_case("members"))
            })
    }
}

fn equality(filter: Option<&str>, allowed: &[&str]) -> Result<Option<(String, String)>, ScimError> {
    let Some(filter) = filter else {
        return Ok(None);
    };
    let parsed = |filter: &str| {
        let (field, expression) = filter.trim().split_once(' ')?;
        let (op, value) = expression.trim_start().split_once(' ')?;
        if !op.eq_ignore_ascii_case("eq")
            || !allowed.iter().any(|key| key.eq_ignore_ascii_case(field))
        {
            return None;
        }
        Some((
            field.to_ascii_lowercase(),
            serde_json::from_str::<String>(value.trim()).ok()?,
        ))
    };
    parsed(filter).map(Some).ok_or(ScimError(
        StatusCode::BAD_REQUEST,
        "Filter must use equality on a supported attribute.",
        Some("invalidFilter"),
    ))
}

fn page_data(page: &Page, resources: Vec<Value>) -> Value {
    let total = resources.len();
    let start = page.start_index.unwrap_or(1).max(1);
    let results: Vec<Value> = resources
        .into_iter()
        .skip(start - 1)
        .take(page.count.unwrap_or(100).min(100))
        .collect();
    json!({"schemas":[LIST],"totalResults":total,"startIndex":start,"itemsPerPage":results.len(),"Resources":results})
}

async fn configuration(
    State(app): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    Ok(value(
        StatusCode::OK,
        json!({
            "schemas":["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
            "patch":{"supported":true}, "bulk":{"supported":false,"maxOperations":0,"maxPayloadSize":0},
            "filter":{"supported":true,"maxResults":100}, "changePassword":{"supported":false},
            "sort":{"supported":false},"etag":{"supported":false},
            "authenticationSchemes":[{"type":"oauthbearertoken","name":"Bearer token","description":"Organization scoped SCIM bearer token","primary":true}]
        }),
    ))
}

#[derive(Deserialize)]
struct DiscoveryPath {
    org: String,
    id: Option<String>,
}

fn discovery(path: DiscoveryPath, page: Page, records: [Value; 2]) -> Result<Response, ScimError> {
    if page.filter.is_some() {
        return Err(ScimError(
            StatusCode::FORBIDDEN,
            "Discovery resources do not support filters.",
            Some("invalidFilter"),
        ));
    }
    let body = match path.id {
        Some(id) => records
            .into_iter()
            .find(|record| record["id"] == id)
            .ok_or(ScimError(
                StatusCode::NOT_FOUND,
                "Resource not found.",
                None,
            ))?,
        None => page_data(&page, records.into()),
    };
    Ok(value(StatusCode::OK, body))
}

const RESOURCES: [(&str, &str, &str); 2] = [("User", "/Users", USER), ("Group", "/Groups", GROUP)];

async fn resource_types(
    State(app): State<Management>,
    Path(path): Path<DiscoveryPath>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &path.org)?;
    let base = prefix(&path.org);
    let records = RESOURCES.map(|(name, endpoint, schema)| json!({
        "schemas":["urn:ietf:params:scim:schemas:core:2.0:ResourceType"],
        "id":name, "name":name, "endpoint":endpoint, "schema":schema,
        "meta":{"resourceType":"ResourceType", "location":format!("{base}/ResourceTypes/{name}")}
    }));
    discovery(path, page, records)
}

fn attributes(schema: &str) -> Value {
    let text = |name: &str, required, uniqueness: &str| {
        json!({
            "name":name, "type":"string", "multiValued":false, "required":required,
            "caseExact":name=="externalId", "mutability":"readWrite", "returned":"default",
            "uniqueness":uniqueness
        })
    };
    let external = text("externalId", false, "server");
    if schema == USER {
        json!([
            text("userName", true, "server"), text("displayName", false, "none"), external,
            {"name":"active", "type":"boolean", "multiValued":false, "required":false,
             "mutability":"readWrite", "returned":"default"}
        ])
    } else {
        json!([
            text("displayName", true, "server"), external,
            {"name":"members", "type":"complex", "multiValued":true, "required":false,
             "mutability":"readWrite", "returned":"default", "subAttributes":[
                {"name":"value", "type":"string", "multiValued":false, "required":true,
                 "caseExact":true, "mutability":"immutable", "returned":"default", "uniqueness":"none"},
                {"name":"$ref", "type":"reference", "referenceTypes":["User"], "multiValued":false,
                 "required":false, "mutability":"readOnly", "returned":"default"},
                {"name":"type", "type":"string", "canonicalValues":["User"], "multiValued":false,
                 "required":false, "caseExact":false, "mutability":"readOnly", "returned":"default",
                 "uniqueness":"none"}
             ]}
        ])
    }
}

async fn schemas(
    State(app): State<Management>,
    Path(path): Path<DiscoveryPath>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &path.org)?;
    let base = prefix(&path.org);
    let records = RESOURCES.map(|(name, _, schema)| {
        json!({
            "schemas":["urn:ietf:params:scim:schemas:core:2.0:Schema"],
            "id":schema, "name":name, "attributes":attributes(schema),
            "meta":{"resourceType":"Schema", "location":format!("{base}/Schemas/{schema}")}
        })
    });
    discovery(path, page, records)
}

async fn list_users(
    State(app): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let filter = equality(page.filter.as_deref(), &["userName", "externalId", "id"])?;
    let scope = org.clone();
    let Json(users) = app.db(move |store, now| store.users(&scope, now)).await?;
    let users = users
        .iter()
        .filter(|user| match &filter {
            Some((field, expected)) => match field.as_str() {
                "username" => user.user_name.eq_ignore_ascii_case(expected),
                "externalid" => user.external_id.as_deref() == Some(expected),
                _ => user.id == *expected,
            },
            None => true,
        })
        .map(|u| user_payload(&org, u))
        .collect();
    Ok(value(StatusCode::OK, page_data(&page, users)))
}

async fn list_groups(
    State(app): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let filter = equality(page.filter.as_deref(), &["displayName", "externalId", "id"])?;
    let scope = org.clone();
    let Json(groups) = app.db(move |store, now| store.groups(&scope, now)).await?;
    let groups = groups
        .iter()
        .filter(|group| match &filter {
            Some((field, expected)) => match field.as_str() {
                "displayname" => group.display_name.eq_ignore_ascii_case(expected),
                "externalid" => group.external_id.as_deref() == Some(expected),
                _ => group.id == *expected,
            },
            None => true,
        })
        .map(|g| group_payload(&org, g, page.include_group_members()))
        .collect();
    Ok(value(StatusCode::OK, page_data(&page, groups)))
}

async fn create_user(
    State(app): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Json(body): Json<UserBody>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let user = body.convert()?;
    let scope = org.clone();
    let Json(user) = app
        .db(move |store, now| store.identity_write(|store| store.put_user(&scope, None, user, now)))
        .await?;
    Ok(created(
        resource_location(&org, "Users", &user.id),
        user_payload(&org, &user),
    ))
}

async fn create_group(
    State(app): State<Management>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Json(body): Json<GroupBody>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let group = body.convert()?;
    let scope = org.clone();
    let Json(group) = app
        .db(move |store, now| {
            store.identity_write(|store| store.put_group(&scope, None, group, now))
        })
        .await?;
    Ok(created(
        resource_location(&org, "Groups", &group.id),
        group_payload(&org, &group, true),
    ))
}

async fn read_user(
    State(app): State<Management>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let scope = org.clone();
    let Json(user) = app
        .db(move |store, now| store.user(&scope, &id, now))
        .await?;
    Ok(value(StatusCode::OK, user_payload(&org, &user)))
}

async fn read_group(
    State(app): State<Management>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let scope = org.clone();
    let Json(group) = app
        .db(move |store, now| store.group(&scope, &id, now))
        .await?;
    Ok(value(
        StatusCode::OK,
        group_payload(&org, &group, page.include_group_members()),
    ))
}

async fn replace_user(
    State(app): State<Management>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<UserBody>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let user = body.convert()?;
    let scope = org.clone();
    let Json(user) = app
        .db(move |store, now| {
            store.identity_write(|store| store.put_user(&scope, Some(&id), user, now))
        })
        .await?;
    Ok(value(StatusCode::OK, user_payload(&org, &user)))
}

async fn replace_group(
    State(app): State<Management>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<GroupBody>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let group = body.convert()?;
    let scope = org.clone();
    let Json(group) = app
        .db(move |store, now| {
            store.identity_write(|store| store.put_group(&scope, Some(&id), group, now))
        })
        .await?;
    Ok(value(StatusCode::OK, group_payload(&org, &group, true)))
}

async fn delete_user(
    State(app): State<Management>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let Json(()) = app
        .db(move |store, now| store.identity_write(|store| store.delete_user(&org, &id, now)))
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn delete_group(
    State(app): State<Management>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let Json(()) = app
        .db(move |store, now| store.identity_write(|store| store.delete_group(&org, &id, now)))
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct Patch {
    schemas: Vec<String>,
    #[serde(rename = "Operations")]
    operations: Vec<Operation>,
}
#[derive(Deserialize)]
struct Operation {
    op: String,
    path: Option<String>,
    #[serde(default)]
    value: Value,
}

impl Patch {
    fn normalize(self, schema: &str) -> Result<Vec<(String, String, Value)>, ScimError> {
        if !self.schemas.iter().any(|schema| schema == PATCH)
            || !(1..=100).contains(&self.operations.len())
        {
            return Err(invalid());
        }
        let mut expanded = Vec::new();
        for entry in self.operations {
            let op = entry.op.to_ascii_lowercase();
            if !matches!(op.as_str(), "add" | "replace" | "remove") {
                return Err(invalid());
            }
            if let Some(path) = entry.path {
                let path = path
                    .strip_prefix(schema)
                    .and_then(|suffix| suffix.strip_prefix(':'))
                    .map(str::to_owned)
                    .unwrap_or(path);
                expanded.push((op, path, entry.value));
            } else if op != "remove" {
                let Value::Object(fields) = entry.value else {
                    return Err(invalid());
                };
                expanded.extend(
                    fields
                        .into_iter()
                        .map(|(path, value)| (op.clone(), path, value)),
                );
            } else {
                return Err(invalid());
            }
        }
        if expanded.len() > 100 {
            return Err(invalid());
        }
        Ok(expanded)
    }
}

async fn patch_user(
    State(app): State<Management>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Patch>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let changes = body.normalize(USER)?;
    let scope = org.clone();
    let Json(user) = app
        .db(move |store, now| {
            store.identity_write(|store| {
                let mut user = store.user(&scope, &id, now)?;
                for (op, path, value) in changes {
                    let path = path.to_ascii_lowercase();
                    let string = || {
                        value
                            .as_str()
                            .map(str::to_owned)
                            .ok_or(StoreError::InvalidIdentity)
                    };
                    match (path.as_str(), op.as_str()) {
                        ("active", "add" | "replace") => {
                            user.active = value
                                .as_bool()
                                .or_else(|| match value.as_str() {
                                    Some("True" | "true") => Some(true),
                                    Some("False" | "false") => Some(false),
                                    _ => None,
                                })
                                .ok_or(StoreError::InvalidIdentity)?
                        }
                        ("username", "add" | "replace") => user.user_name = string()?,
                        ("displayname", "remove") => user.display_name = None,
                        ("displayname", "add" | "replace") => user.display_name = Some(string()?),
                        ("externalid", "remove") => user.external_id = None,
                        ("externalid", "add" | "replace") => user.external_id = Some(string()?),
                        _ => return Err(StoreError::InvalidIdentity),
                    }
                }
                store.put_user(&scope, Some(&id), user, now)
            })
        })
        .await?;
    Ok(value(StatusCode::OK, user_payload(&org, &user)))
}

async fn patch_group(
    State(app): State<Management>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Patch>,
) -> Result<Response, ScimError> {
    app.authorize_provisioning(&headers, &org)?;
    let changes = body.normalize(GROUP)?;
    let scope = org.clone();
    let Json(group) = app
        .db(move |store, now| {
            store.identity_write(|store| {
                let mut group = store.group(&scope, &id, now)?;
                for (op, path, value) in changes {
                    let lower = path.to_ascii_lowercase();
                    let string = || {
                        value
                            .as_str()
                            .map(str::to_owned)
                            .ok_or(StoreError::InvalidIdentity)
                    };
                    match (lower.as_str(), op.as_str()) {
                        ("displayname", "add" | "replace") => group.display_name = string()?,
                        ("externalid", "remove") => group.external_id = None,
                        ("externalid", "add" | "replace") => group.external_id = Some(string()?),
                        ("members", "remove") if value.is_null() => group.members.clear(),
                        ("members", "add" | "replace" | "remove") => {
                            let values = serde_json::from_value::<Vec<Member>>(value)
                                .map_err(|_| StoreError::InvalidIdentity)?;
                            let ids = values
                                .into_iter()
                                .map(|member| member.value)
                                .collect::<BTreeSet<_>>();
                            if op == "add" {
                                group.members.extend(ids);
                            } else if op == "replace" {
                                group.members = ids;
                            } else {
                                group.members.retain(|id| !ids.contains(id));
                            }
                        }
                        (pattern, "remove")
                            if pattern.starts_with("members[") && pattern.ends_with(']') =>
                        {
                            let expr = &path[8..path.len() - 1];
                            if !expr
                                .get(..9)
                                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("value eq "))
                            {
                                return Err(StoreError::InvalidIdentity);
                            }
                            let expected: String = serde_json::from_str(&expr[9..])
                                .map_err(|_| StoreError::InvalidIdentity)?;
                            group.members.remove(&expected);
                        }
                        _ => return Err(StoreError::InvalidIdentity),
                    }
                }
                store.put_group(&scope, Some(&id), group, now)
            })
        })
        .await?;
    Ok(value(StatusCode::OK, group_payload(&org, &group, true)))
}

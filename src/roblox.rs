use crate::model::Target;
use reqwest::{
    Client, StatusCode,
    header::{COOKIE, HeaderValue},
};
use serde::Deserialize;
use zeroize::Zeroizing;

mod servers;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Network,
    RateLimit,
    Auth,
    Permission,
    TargetUnavailable,
    Unsupported,
    Other,
    Cancelled,
}
#[derive(Clone, Debug)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
}
impl Failure {
    pub fn new(kind: FailureKind, message: &str) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
    pub fn network() -> Self {
        Self::new(
            FailureKind::Network,
            "Roblox could not be reached; recovery is suspended until connectivity returns",
        )
    }
}

#[derive(Deserialize)]
pub struct User {
    pub id: u64,
    pub name: String,
}

#[derive(Clone)]
pub struct Roblox {
    client: Client,
    #[cfg(test)]
    pub(crate) user_url: Option<String>,
    #[cfg(test)]
    pub(crate) presence_url: Option<String>,
    #[cfg(test)]
    pub(crate) servers_url: Option<String>,
    #[cfg(test)]
    pub(crate) ticket_url: Option<String>,
    #[cfg(test)]
    pub(crate) reachability_url: Option<String>,
    #[cfg(test)]
    pub(crate) place_universe_url: Option<String>,
    #[cfg(test)]
    pub(crate) universe_games_url: Option<String>,
    #[cfg(test)]
    pub(crate) game_icons_url: Option<String>,
    #[cfg(test)]
    pub(crate) multiget_place_details_url: Option<String>,
}
impl Roblox {
    pub fn new() -> Result<Self, String> {
        let client = Client::builder()
            .use_rustls_tls()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(20))
            .user_agent(concat!("RoLauncher/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| "Unable to initialize HTTPS client")?;
        Ok(Self {
            client,
            #[cfg(test)]
            user_url: None,
            #[cfg(test)]
            presence_url: None,
            #[cfg(test)]
            servers_url: None,
            #[cfg(test)]
            ticket_url: None,
            #[cfg(test)]
            reachability_url: None,
            #[cfg(test)]
            place_universe_url: None,
            #[cfg(test)]
            universe_games_url: None,
            #[cfg(test)]
            game_icons_url: None,
            #[cfg(test)]
            multiget_place_details_url: None,
        })
    }
    fn cookie_header(cookie: &str) -> Result<HeaderValue, Failure> {
        let mut value = HeaderValue::from_str(&format!(".ROBLOSECURITY={cookie}"))
            .map_err(|_| Failure::new(FailureKind::Auth, "Invalid session cookie"))?;
        value.set_sensitive(true);
        Ok(value)
    }
    pub async fn user(&self, cookie: &str) -> Result<User, Failure> {
        let url = "https://users.roblox.com/v1/users/authenticated";
        #[cfg(test)]
        let url = self.user_url.as_deref().unwrap_or(url);
        let response = self
            .client
            .get(url)
            .header(COOKIE, Self::cookie_header(cookie)?)
            .send()
            .await
            .map_err(|_| Failure::network())?;
        Self::check(response.status(), "Account validation")?;
        response.json().await.map_err(|_| {
            Failure::new(
                FailureKind::Unsupported,
                "Roblox identity response was not recognized",
            )
        })
    }
    fn check(status: StatusCode, stage: &str) -> Result<(), Failure> {
        if status.is_success() {
            return Ok(());
        }
        let mut failure = match status {
            StatusCode::UNAUTHORIZED => {
                Failure::new(FailureKind::Auth, "Session expired; sign in again")
            }
            StatusCode::FORBIDDEN => Failure::new(
                FailureKind::Permission,
                "Roblox requires authentication or permission; sign in again",
            ),
            StatusCode::TOO_MANY_REQUESTS => Failure::new(
                FailureKind::RateLimit,
                "Roblox rate limit; retry will be delayed",
            ),
            _ if status.is_server_error() => Failure::network(),
            _ => Failure::new(
                FailureKind::Other,
                "Roblox request failed; check the account and destination",
            ),
        };
        failure.message = format!("{stage}: {} (HTTP {})", failure.message, status.as_u16());
        Err(failure)
    }
    pub async fn reachable(&self) -> bool {
        let url = "https://users.roblox.com/v1/users/1";
        #[cfg(test)]
        let url = self.reachability_url.as_deref().unwrap_or(url);
        self.client
            .get(url)
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    }

    pub(crate) async fn public_username(&self, user_id: u64) -> Option<String> {
        let url = format!("https://users.roblox.com/v1/users/{user_id}");
        let user = self
            .client
            .get(url)
            .timeout(std::time::Duration::from_secs(3))
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json::<User>()
            .await
            .ok()?;
        (user.id == user_id && !user.name.is_empty()).then_some(user.name)
    }
    pub async fn game_details_public(
        &self,
        place_id: u64,
    ) -> Result<(String, Option<String>), Failure> {
        let default_universe_url =
            format!("https://apis.roblox.com/universes/v1/places/{place_id}/universe");
        #[cfg(test)]
        let universe_url = self
            .place_universe_url
            .as_deref()
            .unwrap_or(&default_universe_url);
        #[cfg(not(test))]
        let universe_url = default_universe_url.as_str();

        let universe_resp = self
            .client
            .get(universe_url)
            .send()
            .await
            .map_err(|_| Failure::network())?;
        if universe_resp.status() == StatusCode::NOT_FOUND {
            return Err(Failure::new(
                FailureKind::TargetUnavailable,
                "Game not found",
            ));
        }
        Self::check(universe_resp.status(), "Game lookup")?;
        let universe_json: serde_json::Value = universe_resp
            .json()
            .await
            .map_err(|_| Failure::new(FailureKind::Other, "Game universe unavailable"))?;
        let universe = universe_json["universeId"]
            .as_u64()
            .filter(|&id| id > 0)
            .ok_or_else(|| Failure::new(FailureKind::TargetUnavailable, "Game not found"))?;

        let games_url = "https://games.roblox.com/v1/games";
        #[cfg(test)]
        let games_url = self.universe_games_url.as_deref().unwrap_or(games_url);
        let games_fut = self
            .client
            .get(games_url)
            .query(&[("universeIds", universe.to_string())])
            .send();
        let icon_fut = self.fetch_game_icon_url(universe, None);
        let (games_res, thumbnail) = tokio::join!(games_fut, icon_fut);
        let games_resp = games_res.map_err(|_| Failure::network())?;
        Self::check(games_resp.status(), "Game lookup")?;
        let games_json: serde_json::Value = games_resp
            .json()
            .await
            .map_err(|_| Failure::new(FailureKind::Other, "Game details unavailable"))?;
        let name = games_json["data"][0]["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Failure::new(FailureKind::TargetUnavailable, "Game not found"))?
            .to_string();

        Ok((name, thumbnail))
    }

    async fn fetch_game_icon_url(&self, universe: u64, cookie: Option<&str>) -> Option<String> {
        let icons_url = "https://thumbnails.roblox.com/v1/games/icons";
        #[cfg(test)]
        let icons_url = self.game_icons_url.as_deref().unwrap_or(icons_url);
        let mut req = self.client.get(icons_url).query(&[
            ("universeIds", universe.to_string()),
            ("size", "150x150".into()),
            ("format", "Png".into()),
            ("isCircular", "false".into()),
        ]);
        if let Some(c) = cookie.filter(|s| !s.trim().is_empty()) {
            req = req.header(COOKIE, Self::cookie_header(c).ok()?);
        }
        let response = req.send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let value: serde_json::Value = response.json().await.ok()?;
        value["data"][0]["imageUrl"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    pub async fn game_details_with_optional_cookie(
        &self,
        cookie: Option<&str>,
        place_id: u64,
    ) -> Result<(String, Option<String>), Failure> {
        match self.game_details_public(place_id).await {
            Ok(meta) => Ok(meta),
            Err(public_err) => {
                if let Some(c) = cookie.filter(|s| !s.trim().is_empty())
                    && matches!(
                        public_err.kind,
                        FailureKind::TargetUnavailable
                            | FailureKind::Permission
                            | FailureKind::Auth
                            | FailureKind::Other
                    )
                    && let Ok(meta) = self.game_details(c, place_id).await
                {
                    return Ok(meta);
                }
                Err(public_err)
            }
        }
    }

    pub async fn game_details(
        &self,
        cookie: &str,
        place_id: u64,
    ) -> Result<(String, Option<String>), Failure> {
        let url = "https://games.roblox.com/v1/games/multiget-place-details";
        #[cfg(test)]
        let url = self.multiget_place_details_url.as_deref().unwrap_or(url);
        let response = self
            .client
            .get(url)
            .query(&[("placeIds", place_id.to_string())])
            .header(COOKIE, Self::cookie_header(cookie)?)
            .send()
            .await
            .map_err(|_| Failure::network())?;
        Self::check(response.status(), "Game lookup")?;
        let details: serde_json::Value = response
            .json()
            .await
            .map_err(|_| Failure::new(FailureKind::Other, "Game details unavailable"))?;
        let game = details
            .as_array()
            .and_then(|a| a.first())
            .ok_or_else(|| Failure::new(FailureKind::TargetUnavailable, "Game not found"))?;
        let name = game["name"]
            .as_str()
            .ok_or_else(|| Failure::new(FailureKind::Other, "Game name unavailable"))?
            .to_string();
        let universe = game["universeId"]
            .as_u64()
            .ok_or_else(|| Failure::new(FailureKind::Other, "Game universe unavailable"))?;
        // A delayed thumbnail must not prevent saving a destination.
        let thumbnail = self.fetch_game_icon_url(universe, Some(cookie)).await;
        Ok((name, thumbnail))
    }
    pub async fn launch_uri(
        &self,
        cookie: &str,
        target: &Target,
        tracker: &str,
    ) -> Result<Zeroizing<String>, Failure> {
        target
            .validate()
            .map_err(|_| Failure::new(FailureKind::Other, "Invalid launch destination"))?;
        let header = Self::cookie_header(cookie)?;
        let private = if let Some(link) = &target.private_server_link {
            Some(
                self.resolve_private(header.clone(), target.place_id, link)
                    .await?,
            )
        } else {
            None
        };
        let mut request = self.ticket_request(header.clone(), target.place_id);
        let first = request
            .try_clone()
            .ok_or_else(|| {
                Failure::new(
                    FailureKind::Other,
                    "Unable to prepare authentication request",
                )
            })?
            .send()
            .await
            .map_err(|_| Failure::network())?;
        let response = if first.status() == StatusCode::FORBIDDEN {
            let csrf = first
                .headers()
                .get("x-csrf-token")
                .cloned()
                .ok_or_else(|| {
                    Failure::new(
                        FailureKind::Auth,
                        "Session requires reauthentication; sign in again",
                    )
                })?;
            request = request.header("x-csrf-token", csrf);
            request.send().await.map_err(|_| Failure::network())?
        } else {
            first
        };
        Self::check(response.status(), "Authentication ticket")?;
        let ticket = Zeroizing::new(
            response
                .headers()
                .get("rbx-authentication-ticket")
                .and_then(|v| v.to_str().ok())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Failure::new(
                        FailureKind::Unsupported,
                        "Roblox did not provide an authentication ticket",
                    )
                })?
                .to_owned(),
        );
        let mut join = url::Url::parse("https://assetgame.roblox.com/game/PlaceLauncher.ashx")
            .expect("constant URL");
        if let Some((access, code)) = private {
            join.query_pairs_mut()
                .append_pair("request", "RequestPrivateGame")
                .append_pair("accessCode", &access)
                .append_pair("linkCode", &code);
        } else if let Some(job) = target.job_id {
            join.query_pairs_mut()
                .append_pair("request", "RequestGameJob")
                .append_pair("gameId", &job.to_string());
        } else {
            join.query_pairs_mut().append_pair("request", "RequestGame");
        }
        join.query_pairs_mut()
            .append_pair("placeId", &target.place_id.to_string())
            .append_pair("browserTrackerId", tracker)
            .append_pair("isPlayTogetherGame", "false");
        let encoded: String =
            url::form_urlencoded::byte_serialize(join.as_str().as_bytes()).collect();
        Ok(Zeroizing::new(format!(
            "roblox-player:1+launchmode:play+gameinfo:{}+launchtime:{}+placelauncherurl:{}+browsertrackerid:{}+robloxLocale:en_us+gameLocale:en_us+channel:+LaunchExp:InApp",
            *ticket,
            chrono::Utc::now().timestamp_millis(),
            encoded,
            tracker
        )))
    }
    fn ticket_request(&self, cookie: HeaderValue, place_id: u64) -> reqwest::RequestBuilder {
        // Roblox requires JSON media type even though this endpoint has no parameters.
        // An absent Content-Type passes the CSRF challenge but then receives HTTP 415.
        self.client
            .post({
                #[cfg(test)]
                {
                    self.ticket_url
                        .as_deref()
                        .unwrap_or("https://auth.roblox.com/v1/authentication-ticket/")
                }
                #[cfg(not(test))]
                {
                    "https://auth.roblox.com/v1/authentication-ticket/"
                }
            })
            .header(COOKIE, cookie)
            .header(
                "Referer",
                format!("https://www.roblox.com/games/{place_id}"),
            )
            .json(&serde_json::json!({}))
    }
    async fn resolve_private(
        &self,
        header: HeaderValue,
        place: u64,
        link: &str,
    ) -> Result<(Zeroizing<String>, String), Failure> {
        let parsed = url::Url::parse(link)
            .map_err(|_| Failure::new(FailureKind::Other, "Invalid private link"))?;
        if let Some((_, code)) = parsed
            .query_pairs()
            .find(|(k, _)| k == "privateServerLinkCode")
        {
            let code = code.into_owned();
            let access = self.private_page(header, place, &code).await?;
            return Ok((access, code));
        }
        let code = parsed
            .query_pairs()
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.into_owned())
            .ok_or_else(|| {
                Failure::new(FailureKind::Other, "Private share link is missing its code")
            })?;
        let request = self
            .client
            .post("https://apis.roblox.com/sharelinks/v1/resolve-link")
            .header(COOKIE, header.clone())
            .header("Referer", "https://www.roblox.com/")
            .header("Origin", "https://www.roblox.com")
            .json(&serde_json::json!({"linkId":code,"linkType":"Server"}));
        let first = request
            .try_clone()
            .ok_or_else(|| {
                Failure::new(FailureKind::Other, "Unable to prepare share-link request")
            })?
            .send()
            .await
            .map_err(|_| Failure::network())?;
        let response = if first.status() == StatusCode::FORBIDDEN {
            let csrf = first
                .headers()
                .get("x-csrf-token")
                .cloned()
                .ok_or_else(|| {
                    Failure::new(
                        FailureKind::Permission,
                        "Private-server link requires authentication or permission",
                    )
                })?;
            request
                .header("x-csrf-token", csrf)
                .send()
                .await
                .map_err(|_| Failure::network())?
        } else {
            first
        };
        if response.status() == StatusCode::NOT_FOUND {
            return Err(Failure::new(
                FailureKind::TargetUnavailable,
                "Private-server share link no longer exists",
            ));
        }
        Self::check(response.status(), "Private share-link resolution")?;
        let value: serde_json::Value = response.json().await.map_err(|_| {
            Failure::new(
                FailureKind::Unsupported,
                "Share-link response format was not recognized",
            )
        })?;
        let (access, link_code) = share_invite(&value, place)?;
        let access = match access {
            Some(a) => Zeroizing::new(a),
            None => self.private_page(header, place, &link_code).await?,
        };
        Ok((access, link_code))
    }
    async fn private_page(
        &self,
        header: HeaderValue,
        place: u64,
        code: &str,
    ) -> Result<Zeroizing<String>, Failure> {
        let mut page = url::Url::parse(&format!("https://www.roblox.com/games/{place}"))
            .expect("constant URL");
        page.query_pairs_mut()
            .append_pair("privateServerLinkCode", code);
        for _ in 0..4 {
            let response = self
                .client
                .get(page.clone())
                .header(COOKIE, header.clone())
                .send()
                .await
                .map_err(|_| Failure::network())?;
            if response.status().is_redirection() {
                let next = response
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| page.join(v).ok())
                    .ok_or_else(|| {
                        Failure::new(
                            FailureKind::Unsupported,
                            "Private-server redirect was not recognized",
                        )
                    })?;
                if next.scheme() != "https"
                    || !matches!(next.host_str(), Some("www.roblox.com" | "web.roblox.com"))
                    || !next.username().is_empty()
                    || next.password().is_some()
                    || next.port().is_some()
                {
                    return Err(Failure::new(
                        FailureKind::Unsupported,
                        "Private-server redirect left the allowed Roblox hosts",
                    ));
                }
                page = next;
                continue;
            }
            Self::check(response.status(), "Private-server page")?;
            let html = Zeroizing::new(response.text().await.map_err(|_| Failure::network())?);
            return private_access_code(&html).map(|code|Zeroizing::new(code.to_owned())).ok_or_else(||Failure::new(FailureKind::Unsupported,"Roblox private-server page format was not recognized; refusing to guess the destination"));
        }
        Err(Failure::new(
            FailureKind::Unsupported,
            "Too many private-server redirects",
        ))
    }
}

fn share_invite(
    value: &serde_json::Value,
    place: u64,
) -> Result<(Option<String>, String), Failure> {
    let fail = || {
        Failure::new(
            FailureKind::Unsupported,
            "Roblox share-link invite format was not recognized; use a full private-server game URL",
        )
    };
    let invite = value.get("privateServerInviteData").ok_or_else(fail)?;
    if invite
        .get("placeId")
        .and_then(|v| v.as_u64())
        .is_some_and(|id| id != place)
    {
        return Err(Failure::new(
            FailureKind::Other,
            "Private-server link belongs to a different PlaceId",
        ));
    }
    let code = invite
        .get("linkCode")
        .and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .ok_or_else(fail)?;
    if code.is_empty()
        || code.len() > 512
        || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(fail());
    }
    let access = invite
        .get("accessCode")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    if access
        .as_ref()
        .is_some_and(|code| uuid::Uuid::parse_str(code).is_err())
    {
        return Err(fail());
    }
    Ok((access, code))
}

pub fn normalize_cookie(value: &str) -> Result<Zeroizing<String>, String> {
    let cookie = value
        .trim()
        .strip_prefix(".ROBLOSECURITY=")
        .unwrap_or(value.trim());
    if cookie.is_empty()
        || cookie.len() > 16384
        || cookie.chars().any(|c| c.is_control() || c == ';')
    {
        return Err("Invalid session cookie; paste only the cookie value".into());
    }
    Ok(Zeroizing::new(cookie.to_owned()))
}

fn private_access_code(html: &str) -> Option<&str> {
    let tail = html.split("Roblox.GameLauncher.joinPrivateGame(").nth(1)?;
    let args = tail.split(')').next()?;
    let code = args.split(',').nth(1)?.trim().trim_matches(['\'', '"']);
    uuid::Uuid::parse_str(code).ok()?;
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ticket_requests_preserve_json_body_and_sensitive_cookie_on_csrf_retry() {
        let roblox = Roblox::new().unwrap();
        let request = roblox.ticket_request(Roblox::cookie_header("test-secret").unwrap(), 123);
        let first = request.try_clone().unwrap().build().unwrap();
        let retry = request.header("x-csrf-token", "test-csrf").build().unwrap();
        for request in [&first, &retry] {
            assert_eq!(request.method(), reqwest::Method::POST);
            assert_eq!(request.headers()["content-type"], "application/json");
            assert_eq!(request.body().unwrap().as_bytes().unwrap(), b"{}");
            assert!(request.headers()[COOKIE].is_sensitive());
            assert_eq!(
                request.headers()["referer"],
                "https://www.roblox.com/games/123"
            );
        }
        assert_eq!(retry.headers()["x-csrf-token"], "test-csrf");
    }
    #[test]
    fn failures_identify_stage_and_status_without_response_data() {
        let failure =
            Roblox::check(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Authentication ticket").unwrap_err();
        assert_eq!(failure.kind, FailureKind::Other);
        assert!(failure.message.contains("Authentication ticket:"));
        assert!(failure.message.contains("HTTP 415"));
        assert_eq!(
            Roblox::check(StatusCode::TOO_MANY_REQUESTS, "Authentication ticket")
                .unwrap_err()
                .kind,
            FailureKind::RateLimit
        );
        assert_eq!(
            Roblox::check(StatusCode::UNAUTHORIZED, "Account validation")
                .unwrap_err()
                .kind,
            FailureKind::Auth
        );
    }
    #[test]
    fn cookie_validation_and_private_parser() {
        assert!(normalize_cookie("cookie\r\nInjected: value").is_err());
        assert_eq!(
            &*normalize_cookie(".ROBLOSECURITY=example").unwrap(),
            "example"
        );
        assert_eq!(
            private_access_code(
                "Roblox.GameLauncher.joinPrivateGame(123, '12345678-1234-1234-1234-123456789012')"
            ),
            Some("12345678-1234-1234-1234-123456789012")
        );
        assert!(private_access_code("unexpected page").is_none());
    }
    #[test]
    fn share_invites_reject_unknown_formats_and_wrong_places() {
        let good = serde_json::json!({"privateServerInviteData":{"placeId":1,"linkCode":"12345678901234567890","accessCode":"12345678-1234-1234-1234-123456789012"}});
        assert!(share_invite(&good, 1).is_ok());
        assert!(share_invite(&good, 2).is_err());
        assert!(share_invite(&serde_json::json!({"error":"unknown"}), 1).is_err());
    }

    async fn spawn_mock_http(
        responses: std::collections::HashMap<&'static str, (&'static str, String)>,
    ) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let map = std::sync::Arc::new(responses);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let map = map.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let base_path = path.split('?').next().unwrap_or(path);
                    let (status, body) = map
                        .get(base_path)
                        .cloned()
                        .unwrap_or(("404 Not Found", "{}".to_string()));
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn public_game_details_succeeds_without_cookie_and_handles_missing_icon() {
        let base = spawn_mock_http(std::collections::HashMap::from([
            ("/universe", ("200 OK", r#"{"universeId":1359573625}"#.into())),
            (
                "/games",
                (
                    "200 OK",
                    r#"{"data":[{"id":1359573625,"name":"Deepwoken"}]}"#.into(),
                ),
            ),
            (
                "/icons",
                (
                    "200 OK",
                    r#"{"data":[{"targetId":1359573625,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/test/150/150/Image/Png/noFilter"}]}"#.into(),
                ),
            ),
        ]))
        .await;
        let mut rbx = Roblox::new().unwrap();
        rbx.place_universe_url = Some(format!("{base}/universe"));
        rbx.universe_games_url = Some(format!("{base}/games"));
        rbx.game_icons_url = Some(format!("{base}/icons"));

        let (name, thumb) = rbx
            .game_details_with_optional_cookie(None, 4111023553)
            .await
            .unwrap();
        assert_eq!(name, "Deepwoken");
        assert_eq!(
            thumb.as_deref(),
            Some("https://tr.rbxcdn.com/test/150/150/Image/Png/noFilter")
        );

        rbx.game_icons_url = Some(format!("{base}/missing-icons"));
        let (name2, thumb2) = rbx
            .game_details_with_optional_cookie(None, 4111023553)
            .await
            .unwrap();
        assert_eq!(name2, "Deepwoken");
        assert!(thumb2.is_none());
    }

    #[tokio::test]
    async fn game_details_falls_back_to_authenticated_endpoint_when_public_unavailable() {
        let base = spawn_mock_http(std::collections::HashMap::from([
            ("/universe", ("404 Not Found", "{}".into())),
            (
                "/multiget",
                (
                    "200 OK",
                    r#"[{"placeId":99,"name":"Private Test","universeId":777}]"#.into(),
                ),
            ),
            (
                "/icons",
                (
                    "200 OK",
                    r#"{"data":[{"targetId":777,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/priv.png"}]}"#.into(),
                ),
            ),
        ]))
        .await;
        let mut rbx = Roblox::new().unwrap();
        rbx.place_universe_url = Some(format!("{base}/universe"));
        rbx.multiget_place_details_url = Some(format!("{base}/multiget"));
        rbx.game_icons_url = Some(format!("{base}/icons"));

        let err = rbx
            .game_details_with_optional_cookie(None, 99)
            .await
            .unwrap_err();
        assert_eq!(err.kind, FailureKind::TargetUnavailable);

        let (name, thumb) = rbx
            .game_details_with_optional_cookie(Some("cookie-val"), 99)
            .await
            .unwrap();
        assert_eq!(name, "Private Test");
        assert_eq!(thumb.as_deref(), Some("https://tr.rbxcdn.com/priv.png"));
    }
}

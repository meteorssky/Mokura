//! 來源位址與驗證失敗日誌（F30、DL-064、DL-065）。
//!
//! 日誌格式是 fail2ban 範例 filter（`deploy/fail2ban/`）的依據，模組名稱也出現在日誌行裡；
//! 改動任一者要一起改 filter。

use std::net::IpAddr;

use axum::http::HeaderMap;

const REAL_IP: &str = "x-real-ip";

/// 限流與日誌共用的來源位址：直接連線位址；只有它在 `trusted_proxies` 內時才改用
/// `X-Real-IP`。標頭缺少、重複或不是單一 IP 就退回直接連線位址。
pub fn client_ip(trusted: &[IpAddr], peer: IpAddr, headers: &HeaderMap) -> IpAddr {
    let peer = peer.to_canonical();
    if !trusted.iter().any(|proxy| proxy.to_canonical() == peer) {
        return peer;
    }
    let mut values = headers.get_all(REAL_IP).iter();
    match (values.next(), values.next()) {
        (Some(value), None) => value
            .to_str()
            .ok()
            .and_then(|text| text.parse::<IpAddr>().ok())
            .map_or(peer, |ip| ip.to_canonical()),
        _ => peer,
    }
}

/// 送了什麼憑證
#[derive(Debug, Clone, Copy)]
pub enum Credential {
    /// Web 登入的密碼
    Password,
    /// 桌面版首次連線（裝置登入）的密碼
    Device,
    /// `Authorization` 標頭
    Token,
}

/// 寫一行固定格式的警告。參數型別讓密碼、token 與任何使用者輸入的字串進不來。
pub fn failed(kind: Credential, ip: IpAddr) {
    let kind = match kind {
        Credential::Password => "password",
        Credential::Device => "device",
        Credential::Token => "token",
    };
    tracing::warn!("event=auth_failed kind={kind} ip={ip}");
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(values: &[&'static str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(REAL_IP, HeaderValue::from_static(value));
        }
        headers
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    /// T34：只有信任代理的 `X-Real-IP` 會被採用，格式不對就退回直接連線位址。
    #[test]
    fn t34_real_ip_only_from_trusted_proxy() {
        let trusted = [ip("10.0.0.1"), ip("::1")];
        let from = |peer: &str, values: &[&'static str]| {
            client_ip(&trusted, ip(peer), &headers(values)).to_string()
        };
        assert_eq!(from("10.0.0.1", &["192.0.2.7"]), "192.0.2.7");
        assert_eq!(from("::1", &["2001:db8::7"]), "2001:db8::7");
        // 雙協定監聽時 IPv4 會以對應的 IPv6 位址出現
        assert_eq!(from("::ffff:10.0.0.1", &["::ffff:192.0.2.7"]), "192.0.2.7");
        assert_eq!(from("10.0.0.2", &["192.0.2.7"]), "10.0.0.2");
        for bad in [
            &[][..],
            &["192.0.2.7, 192.0.2.8"],
            &["192.0.2.7:443"],
            &["192.0.2.7 event=auth_failed"],
            &["evil.example"],
            &[""],
            &["192.0.2.7", "192.0.2.8"],
        ] {
            assert_eq!(from("10.0.0.1", bad), "10.0.0.1", "{bad:?}");
        }
        assert_eq!(
            client_ip(&[], ip("10.0.0.1"), &headers(&["192.0.2.7"])),
            ip("10.0.0.1")
        );
    }
}

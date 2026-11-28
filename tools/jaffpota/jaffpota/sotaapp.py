"""sotaapp2 の公開 API を呼ぶ小さなクライアント(verify_served が使う)。認証はしない。
取り込みは管理画面(docs/summit-batch.md)。
"""
import json
import urllib.error
import urllib.parse
import urllib.request

# Python の既定の User-Agent(Python-urllib)は sotaapp2 の前の Cloudflare に 403 で拒まれる
USER_AGENT = "sotalive-jaffpota/1.0"


class ApiError(Exception):
    def __init__(self, status, body):
        super().__init__(f"HTTP {status}: {str(body)[:300]}")
        self.status = status
        self.body = body


def http_request(method, url, headers, body, timeout=60):
    """(status, headers, body のバイト列)を返す。4xx・5xx も例外にしない"""
    req = urllib.request.Request(url, data=body, method=method, headers={"User-Agent": USER_AGENT, **headers})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status, dict(r.headers), r.read()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read()


def quote_code(code):
    """山頂コードは `/` を含むので、パスの 1 つの要素として送る(JA%2FKN-017)"""
    return urllib.parse.quote(code, safe="")


class Client:
    def __init__(self, base_url, request=None):
        self.base = base_url.rstrip("/")
        # 呼び出し時に解決する(テストが差し替えられるように)
        self._request = request or (lambda *a: http_request(*a))

    def get(self, path):
        status, _, raw = self._request("GET", f"{self.base}/api/v2{path}", {"Accept": "application/json"}, None)
        text = raw.decode("utf-8", "replace")
        if status >= 400:
            raise ApiError(status, text)
        return json.loads(text) if text.strip() else None

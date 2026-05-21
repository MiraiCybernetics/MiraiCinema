from __future__ import annotations

import json
import os
import re
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from pathlib import Path
from typing import Any


RELEASE_YEAR_RE = re.compile(r"\b(19\d{2}|20\d{2})\b")
SEASON_EPISODE_RE = re.compile(
    r"(?i)(?:s(?P<s1>\d{1,2})[\s._-]*e(?P<e1>\d{1,3})|"
    r"(?P<s2>\d{1,2})x(?P<e2>\d{1,3})|"
    r"第(?P<s3>\d{1,2})[季部][^\d]{0,4}第(?P<e3>\d{1,3})[集话話])"
)
EPISODE_ONLY_RE = re.compile(r"(?i)(?:^|[\s._-])(?:e|ep|episode)?(?P<e>\d{1,3})(?:$|[\s._-])")

NOISE_TOKENS = {
    "1080p",
    "2160p",
    "720p",
    "480p",
    "uhd",
    "hdr",
    "hdr10",
    "dv",
    "dolby",
    "bluray",
    "blu-ray",
    "bdrip",
    "webrip",
    "web-dl",
    "webdl",
    "hdtv",
    "x264",
    "x265",
    "h264",
    "h265",
    "hevc",
    "avc",
    "aac",
    "ddp",
    "dts",
    "truehd",
    "atmos",
    "proper",
    "repack",
}

WIKIDATA_MOVING_IMAGE_QIDS = {
    "Q11424",  # film
    "Q15416",  # television program
    "Q5398426",  # television series
    "Q1259759",  # miniseries
    "Q21191270",  # television series episode
    "Q63952888",  # anime television series
}
WIKIDATA_TV_PART_QIDS = {
    "Q3464665",  # television series season
    "Q21191270",  # television series episode
}


@dataclass
class MetadataConfig:
    llm_api_key: str
    llm_base_url: str
    llm_model: str
    llm_rpm: int
    tmdb_api_key: str
    tmdb_language: str = "zh-CN"
    metadata_workers: int = 16


class RpmLimiter:
    def __init__(self, rpm: int) -> None:
        self.interval = 60.0 / max(1, rpm)
        self.lock = threading.Lock()
        self.next_at = 0.0

    def wait(self) -> None:
        with self.lock:
            now = time.monotonic()
            delay = max(0.0, self.next_at - now)
            self.next_at = max(now, self.next_at) + self.interval
        if delay:
            time.sleep(delay)


_llm_limiters: dict[tuple[str, str, int], RpmLimiter] = {}
_llm_limiters_lock = threading.Lock()


def load_dotenv(path: Path) -> None:
    if not path.exists():
        return
    for raw_line in path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        key = key.strip()
        value = value.strip().strip('"').strip("'")
        if key and key not in os.environ:
            os.environ[key] = value


def load_metadata_config(app_root: Path) -> MetadataConfig:
    load_dotenv(app_root / ".env")
    return MetadataConfig(
        llm_api_key=os.getenv("DASHSCOPE_API_KEY")
        or os.getenv("LLM_API_KEY")
        or os.getenv("OPENAI_API_KEY")
        or "",
        llm_base_url=os.getenv("LLM_BASE_URL")
        or os.getenv("DASHSCOPE_BASE_URL")
        or "https://dashscope.aliyuncs.com/compatible-mode/v1",
        llm_model=os.getenv("LLM_MODEL") or "qwen3.6-plus",
        llm_rpm=env_int("LLM_RPM", 60, minimum=1),
        tmdb_api_key=os.getenv("TMDB_API_KEY")
        or os.getenv("TMDB_BEARER_TOKEN")
        or "",
        tmdb_language=os.getenv("TMDB_LANGUAGE") or "zh-CN",
        metadata_workers=env_int("METADATA_WORKERS", 16, minimum=1, maximum=64),
    )


def enrich_video_metadata(
    video: dict[str, Any],
    config: MetadataConfig,
    force_llm_parse: bool = False,
    lookup_metadata: bool = True,
) -> dict[str, Any]:
    parsed = None if force_llm_parse else cached_llm_parse(video)
    if parsed is None:
        parsed = parse_with_llm(video, config)
    if not lookup_metadata:
        return parsed_metadata_update(video, parsed)
    source_result = search_tmdb(parsed, config) if config.tmdb_api_key else None
    if not source_result:
        source_result = search_wikidata(parsed)

    now = utc_now()
    result: dict[str, Any] = {
        "media_type": parsed.get("media_type") or "other",
        "parsed_title": parsed.get("title") or "",
        "parsed_year": parsed.get("year"),
        "season_number": parsed.get("season"),
        "episode_number": parsed.get("episode"),
        "episode_title": parsed.get("episode_title") or "",
        "display_title": parsed.get("title") or video.get("name") or "",
        "chinese_title": parsed.get("chinese_title") or "",
        "original_title": parsed.get("original_title") or "",
        "release_year": parsed.get("year"),
        "poster_url": "",
        "overview": "",
        "cast_json": "[]",
        "metadata_source": "",
        "metadata_id": "",
        "metadata_status": "not_found",
        "metadata_error": "",
        "metadata_json": json.dumps({"parsed": parsed}, ensure_ascii=False),
        "enriched_at": now,
    }

    if source_result:
        cast = source_result.get("cast") or []
        release_year = source_result.get("release_year") or parsed.get("year")
        result.update(
            {
                "display_title": source_result.get("title")
                or parsed.get("title")
                or video.get("name")
                or "",
                "chinese_title": source_result.get("chinese_title")
                or parsed.get("chinese_title")
                or "",
                "original_title": source_result.get("original_title")
                or parsed.get("original_title")
                or "",
                "release_year": release_year,
                "poster_url": source_result.get("poster_url") or "",
                "overview": source_result.get("overview") or "",
                "cast_json": json.dumps(cast[:12], ensure_ascii=False),
                "metadata_source": source_result.get("source") or "",
                "metadata_id": source_result.get("source_id") or "",
                "metadata_status": "done",
                "metadata_json": json.dumps(
                    {"parsed": parsed, "source": source_result.get("raw") or {}},
                    ensure_ascii=False,
                ),
            }
        )

    if result["media_type"] == "other" and (
        result.get("season_number") or result.get("episode_number")
    ):
        result["media_type"] = "tv"
    return result


def parsed_metadata_update(video: dict[str, Any], parsed: dict[str, Any]) -> dict[str, Any]:
    raw = video.get("metadata_json") or "{}"
    try:
        metadata_json = json.loads(raw) if isinstance(raw, str) else raw
    except json.JSONDecodeError:
        metadata_json = {}
    if not isinstance(metadata_json, dict):
        metadata_json = {}
    metadata_json["parsed"] = parsed

    result: dict[str, Any] = {
        "media_type": parsed.get("media_type") or "other",
        "parsed_title": parsed.get("title") or "",
        "parsed_year": parsed.get("year"),
        "season_number": parsed.get("season"),
        "episode_number": parsed.get("episode"),
        "episode_title": parsed.get("episode_title") or "",
        "metadata_json": json.dumps(metadata_json, ensure_ascii=False),
        "enriched_at": utc_now(),
    }
    if not video.get("metadata_source"):
        result.update(
            {
                "display_title": parsed.get("title") or video.get("name") or "",
                "chinese_title": parsed.get("chinese_title") or "",
                "original_title": parsed.get("original_title") or "",
                "release_year": parsed.get("year"),
            }
        )
    if result["media_type"] == "other" and (
        result.get("season_number") or result.get("episode_number")
    ):
        result["media_type"] = "tv"
    return result


def cached_llm_parse(video: dict[str, Any]) -> dict[str, Any] | None:
    raw = video.get("metadata_json") or "{}"
    try:
        metadata = json.loads(raw) if isinstance(raw, str) else raw
    except json.JSONDecodeError:
        return None
    if not isinstance(metadata, dict):
        return None
    parsed = metadata.get("parsed") or {}
    if not isinstance(parsed, dict) or parsed.get("parser") != "llm":
        return None
    cached = normalize_parse(parsed)
    cached["parser"] = "llm"
    cached["cached"] = True
    return cached


def parse_with_llm(video: dict[str, Any], config: MetadataConfig) -> dict[str, Any]:
    fallback = parse_with_regex(video)
    if not config.llm_api_key:
        fallback["parser"] = "regex"
        return fallback

    try:
        from openai import OpenAI

        client = OpenAI(api_key=config.llm_api_key, base_url=config.llm_base_url)
        prompt = {
            "file_name": video.get("name") or "",
            "relative_path": video.get("rel_path") or "",
            "fallback_parse": fallback,
        }
        llm_limiter(config).wait()
        response = client.responses.create(
            model=config.llm_model,
            input=[
                {
                    "role": "system",
                    "content": (
                        "你是影视文件名解析器。只返回一个 JSON 对象，不要解释。"
                        "字段：media_type(movie/tv/other), title, original_title, "
                        "chinese_title, year, season, episode, episode_title, confidence。"
                        "无法判断的字段用 null 或空字符串。不要把清晰度、字幕组、编码、"
                        "网站名当作标题。"
                    ),
                },
                {
                    "role": "user",
                    "content": json.dumps(prompt, ensure_ascii=False),
                },
            ],
        )
        parsed = parse_json_object(response.output_text)
        return normalize_parse({**fallback, **parsed, "parser": "llm"})
    except Exception as exc:
        fallback["parser"] = "regex"
        fallback["parser_error"] = str(exc)
        return fallback


def parse_with_regex(video: dict[str, Any]) -> dict[str, Any]:
    rel_path = str(video.get("rel_path") or "")
    name = str(video.get("name") or Path(rel_path).name)
    stem = Path(name).stem
    cleaned = re.sub(r"[\[\(【（].*?[\]\)】）]", " ", stem)
    cleaned = cleaned.replace("_", " ").replace(".", " ")
    cleaned = re.sub(r"\s+", " ", cleaned).strip()

    year = None
    year_match = RELEASE_YEAR_RE.search(cleaned)
    if year_match:
        year = int(year_match.group(1))

    season = None
    episode = None
    episode_title = ""
    se_match = SEASON_EPISODE_RE.search(cleaned)
    if se_match:
        groups = se_match.groupdict()
        season = int(groups.get("s1") or groups.get("s2") or groups.get("s3") or 1)
        episode = int(groups.get("e1") or groups.get("e2") or groups.get("e3") or 0) or None
        episode_title = cleaned[se_match.end() :].strip(" -._")
    else:
        ep_match = EPISODE_ONLY_RE.search(cleaned)
        if ep_match and has_series_hint(rel_path):
            season = season_from_path(rel_path) or 1
            episode = int(ep_match.group("e"))

    split_at = len(cleaned)
    for match in [year_match, se_match]:
        if match:
            split_at = min(split_at, match.start())
    title = cleaned[:split_at].strip(" -._")
    title = remove_noise(title) or Path(rel_path).parent.name or stem

    media_type = "tv" if season or episode or has_series_hint(rel_path) else "movie"
    return normalize_parse(
        {
            "media_type": media_type,
            "title": title,
            "original_title": "",
            "chinese_title": title if contains_cjk(title) else "",
            "year": year,
            "season": season,
            "episode": episode,
            "episode_title": episode_title,
            "confidence": 0.45,
        }
    )


def normalize_parse(value: dict[str, Any]) -> dict[str, Any]:
    media_type = str(value.get("media_type") or "other").lower()
    if media_type not in {"movie", "tv", "other"}:
        media_type = "other"
    return {
        "media_type": media_type,
        "title": str(value.get("title") or "").strip(),
        "original_title": str(value.get("original_title") or "").strip(),
        "chinese_title": str(value.get("chinese_title") or "").strip(),
        "year": to_int(value.get("year")),
        "season": to_int(value.get("season")),
        "episode": to_int(value.get("episode")),
        "episode_title": str(value.get("episode_title") or "").strip(),
        "confidence": value.get("confidence") or 0,
        "parser": value.get("parser") or "",
        "parser_error": value.get("parser_error") or "",
    }


def search_tmdb(parsed: dict[str, Any], config: MetadataConfig) -> dict[str, Any] | None:
    queries = unique_strings(
        [
            parsed.get("chinese_title"),
            parsed.get("title"),
            parsed.get("original_title"),
        ]
    )
    if not queries:
        return None
    media_type = parsed.get("media_type") or "movie"
    candidates: list[dict[str, Any]] = []
    for query in queries:
        candidates.extend(tmdb_candidates_for_query(media_type, query, parsed.get("year"), config))
    candidates = dedupe_tmdb_candidates(candidates)

    best = pick_tmdb_candidate(candidates, parsed)
    if not best:
        return None

    kind = "tv" if best.get("media_type") == "tv" else "movie"
    detail = tmdb_get(f"/{kind}/{best['id']}", config, {"append_to_response": "credits"})
    if not detail:
        return None

    if kind == "tv":
        title = detail.get("name") or ""
        original_title = detail.get("original_name") or ""
        date = detail.get("first_air_date") or ""
    else:
        title = detail.get("title") or ""
        original_title = detail.get("original_title") or ""
        date = detail.get("release_date") or ""

    poster_path = detail.get("poster_path") or ""
    cast = [
        item.get("name")
        for item in (detail.get("credits") or {}).get("cast", [])[:12]
        if item.get("name")
    ]
    return {
        "source": "tmdb",
        "source_id": f"tmdb:{kind}:{detail.get('id')}",
        "title": title,
        "chinese_title": title if contains_cjk(title) else "",
        "original_title": original_title,
        "release_year": year_from_date(date),
        "poster_url": f"https://image.tmdb.org/t/p/w500{poster_path}" if poster_path else "",
        "overview": detail.get("overview") or "",
        "cast": cast,
        "raw": compact_tmdb(detail),
    }


def tmdb_candidates_for_query(
    media_type: str, query: str, year: int | None, config: MetadataConfig
) -> list[dict[str, Any]]:
    if media_type == "tv":
        return tmdb_search("tv", query, None, config)
    if media_type == "movie":
        return tmdb_search_with_year_fallback("movie", query, year, config)
    return [
        *tmdb_search_with_year_fallback("movie", query, year, config),
        *tmdb_search("tv", query, None, config),
    ]


def tmdb_search_with_year_fallback(
    kind: str, query: str, year: int | None, config: MetadataConfig
) -> list[dict[str, Any]]:
    results = tmdb_search(kind, query, year, config)
    if year:
        results.extend(tmdb_search(kind, query, None, config))
    return results


def dedupe_tmdb_candidates(candidates: list[dict[str, Any]]) -> list[dict[str, Any]]:
    deduped: list[dict[str, Any]] = []
    seen: set[tuple[str, Any]] = set()
    for item in candidates:
        key = (str(item.get("media_type") or ""), item.get("id"))
        if key in seen:
            continue
        seen.add(key)
        deduped.append(item)
    return deduped


def tmdb_search(
    kind: str, query: str, year: int | None, config: MetadataConfig
) -> list[dict[str, Any]]:
    params: dict[str, Any] = {"query": query, "include_adult": "false"}
    if year:
        params["first_air_date_year" if kind == "tv" else "year"] = year
    data = tmdb_get(f"/search/{kind}", config, params)
    results = data.get("results", []) if data else []
    for item in results:
        item["media_type"] = kind
    return results


def tmdb_get(
    path: str, config: MetadataConfig, params: dict[str, Any] | None = None
) -> dict[str, Any]:
    params = dict(params or {})
    params["language"] = config.tmdb_language
    if not looks_like_bearer(config.tmdb_api_key):
        params["api_key"] = config.tmdb_api_key
    url = "https://api.themoviedb.org/3" + path + "?" + urllib.parse.urlencode(params)
    headers = {"Accept": "application/json"}
    if looks_like_bearer(config.tmdb_api_key):
        headers["Authorization"] = f"Bearer {config.tmdb_api_key}"
    return http_json(url, headers=headers)


def pick_tmdb_candidate(
    candidates: list[dict[str, Any]], parsed: dict[str, Any]
) -> dict[str, Any] | None:
    if not candidates:
        return None
    target_titles = unique_strings(
        [
            parsed.get("title"),
            parsed.get("chinese_title"),
            parsed.get("original_title"),
        ]
    )
    target_norms = {normalize_title(title) for title in target_titles if normalize_title(title)}
    target_year = parsed.get("year")
    media_type = parsed.get("media_type") or ""

    def score(item: dict[str, Any]) -> tuple[int, float]:
        title = item.get("title") or item.get("name") or ""
        original = item.get("original_title") or item.get("original_name") or ""
        title_norm = normalize_title(title)
        original_norm = normalize_title(original)
        candidate_norms = {value for value in [title_norm, original_norm] if value}
        item_year = year_from_date(item.get("release_date") or item.get("first_air_date") or "")
        title_score = 0
        title_score += 45 * len(candidate_norms & target_norms)
        if any(
            target in candidate
            for target in target_norms
            for candidate in candidate_norms
            if target
        ):
            title_score += 18
        if media_type != "tv" and target_year and item_year == target_year:
            title_score += 25
        return (title_score, float(item.get("popularity") or 0))

    best = max(candidates, key=score)
    return best if score(best)[0] >= 18 else None


def search_wikidata(parsed: dict[str, Any]) -> dict[str, Any] | None:
    queries = unique_strings(
        [
            parsed.get("chinese_title"),
            parsed.get("title"),
            parsed.get("original_title"),
        ]
    )
    best: dict[str, Any] | None = None
    best_score = -1
    for query in queries:
        for language in ["zh", "en"]:
            for item in wikidata_search_entities(query, language)[:5]:
                entity_id = item.get("id")
                if not entity_id:
                    continue
                entity = wikidata_entity(entity_id)
                score = score_wikidata(entity, item, parsed)
                if score > best_score:
                    best = wikidata_to_result(entity, parsed)
                    best_score = score
            time.sleep(0.05)
    if best and best_score >= 10:
        return best
    return None


def wikidata_search_entities(query: str, language: str) -> list[dict[str, Any]]:
    params = urllib.parse.urlencode(
        {
            "action": "wbsearchentities",
            "format": "json",
            "language": language,
            "uselang": "zh",
            "search": query,
            "limit": "8",
        }
    )
    data = http_json(f"https://www.wikidata.org/w/api.php?{params}")
    return data.get("search", []) if data else []


def wikidata_entity(entity_id: str) -> dict[str, Any]:
    data = http_json(f"https://www.wikidata.org/wiki/Special:EntityData/{entity_id}.json")
    return ((data.get("entities") or {}).get(entity_id) or {}) if data else {}


def wikidata_to_result(entity: dict[str, Any], parsed: dict[str, Any]) -> dict[str, Any]:
    labels = entity.get("labels") or {}
    title = pick_label(labels, ["zh-cn", "zh-hans", "zh", "en"])
    original_title = pick_label(labels, ["en", "ja", "ko"]) or title
    claims = entity.get("claims") or {}
    year = (
        claim_year(claims, "P577")
        or claim_year(claims, "P580")
        or claim_year(claims, "P571")
        or parsed.get("year")
    )
    cast_ids = claim_entity_ids(claims, "P161")[:12]
    cast = wikidata_labels(cast_ids) if cast_ids else []
    image_name = claim_string(claims, "P18")
    return {
        "source": "wikidata",
        "source_id": entity.get("id") or "",
        "title": title or parsed.get("title") or "",
        "chinese_title": title if contains_cjk(title) else "",
        "original_title": original_title or "",
        "release_year": year,
        "poster_url": commons_image_url(image_name) if image_name else "",
        "overview": pick_description(entity.get("descriptions") or {}),
        "cast": cast,
        "raw": {
            "id": entity.get("id"),
            "labels": labels,
            "descriptions": entity.get("descriptions") or {},
        },
    }


def score_wikidata(
    entity: dict[str, Any], search_item: dict[str, Any], parsed: dict[str, Any]
) -> int:
    if not entity:
        return -100
    claims = entity.get("claims") or {}
    instance_ids = set(claim_entity_ids(claims, "P31"))
    if "Q5" in instance_ids:
        return -50
    if parsed.get("media_type") == "tv" and is_wikidata_tv_part(
        entity, search_item, instance_ids
    ):
        return -80
    description = (
        str(search_item.get("description") or "")
        + " "
        + pick_description(entity.get("descriptions") or {})
    ).lower()
    relevant_type = bool(instance_ids & WIKIDATA_MOVING_IMAGE_QIDS) or any(
        token in description
        for token in ["film", "television", "series", "movie", "电影", "电视剧", "影集"]
    )
    if not relevant_type:
        return 0

    title = parsed.get("title") or parsed.get("chinese_title") or ""
    labels = entity.get("labels") or {}
    label_text = " ".join(
        label.get("value", "")
        for key, label in labels.items()
        if key in {"zh", "zh-cn", "zh-hans", "en", "ja", "ko"}
    )
    exact_title, partial_title = wikidata_title_match(labels, parsed)
    if parsed.get("media_type") == "tv" and not exact_title:
        return 5 if partial_title else 0
    score = 10
    if exact_title:
        score += 30
    elif title and normalize_title(title) in normalize_title(label_text):
        score += 18
    target_year = parsed.get("year")
    entity_year = claim_year(claims, "P577") or claim_year(claims, "P580")
    if target_year and entity_year == target_year:
        score += 20
    if instance_ids & WIKIDATA_MOVING_IMAGE_QIDS:
        score += 10
    return score


def wikidata_title_match(
    labels: dict[str, Any], parsed: dict[str, Any]
) -> tuple[bool, bool]:
    target_titles = unique_strings(
        [
            parsed.get("title"),
            parsed.get("chinese_title"),
            parsed.get("original_title"),
        ]
    )
    target_norms = [normalize_title(title) for title in target_titles if normalize_title(title)]
    label_norms = [
        normalize_title(label.get("value", ""))
        for key, label in labels.items()
        if key in {"zh", "zh-cn", "zh-hans", "en", "ja", "ko"}
    ]
    label_norms = [title for title in label_norms if title]
    exact = any(label == target for label in label_norms for target in target_norms)
    partial = any(
        target in label or label in target
        for label in label_norms
        for target in target_norms
        if label and target
    )
    return exact, partial


def is_wikidata_tv_part(
    entity: dict[str, Any], search_item: dict[str, Any], instance_ids: set[str]
) -> bool:
    if instance_ids & WIKIDATA_TV_PART_QIDS:
        return True
    labels = entity.get("labels") or {}
    label_text = " ".join(
        label.get("value", "")
        for key, label in labels.items()
        if key in {"zh", "zh-cn", "zh-hans", "en", "ja", "ko"}
    )
    description = (
        str(search_item.get("description") or "")
        + " "
        + pick_description(entity.get("descriptions") or {})
    )
    text = f"{label_text} {description}"
    return bool(
        re.search(r"(?i)\b(?:season|series)\s*\d+\b", text)
        or re.search(r"第\s*[一二三四五六七八九十百\d]+\s*季", text)
    )


def wikidata_labels(entity_ids: list[str]) -> list[str]:
    if not entity_ids:
        return []
    params = urllib.parse.urlencode(
        {
            "action": "wbgetentities",
            "format": "json",
            "ids": "|".join(entity_ids),
            "props": "labels",
            "languages": "zh-cn|zh-hans|zh|en|ja|ko",
        }
    )
    data = http_json(f"https://www.wikidata.org/w/api.php?{params}")
    entities = data.get("entities", {}) if data else {}
    names: list[str] = []
    for entity_id in entity_ids:
        labels = (entities.get(entity_id) or {}).get("labels") or {}
        name = pick_label(labels, ["zh-cn", "zh-hans", "zh", "en", "ja", "ko"])
        if name:
            names.append(name)
    return names


def claim_entity_ids(claims: dict[str, Any], prop: str) -> list[str]:
    ids: list[str] = []
    for claim in claims.get(prop, []):
        value = (((claim.get("mainsnak") or {}).get("datavalue") or {}).get("value") or {})
        entity_id = value.get("id")
        if entity_id:
            ids.append(entity_id)
    return ids


def claim_year(claims: dict[str, Any], prop: str) -> int | None:
    for claim in claims.get(prop, []):
        value = (((claim.get("mainsnak") or {}).get("datavalue") or {}).get("value") or {})
        time_value = value.get("time")
        if isinstance(time_value, str):
            match = RELEASE_YEAR_RE.search(time_value)
            if match:
                return int(match.group(1))
    return None


def claim_string(claims: dict[str, Any], prop: str) -> str:
    for claim in claims.get(prop, []):
        value = ((claim.get("mainsnak") or {}).get("datavalue") or {}).get("value")
        if isinstance(value, str) and value:
            return value
    return ""


def http_json(url: str, headers: dict[str, str] | None = None) -> dict[str, Any]:
    request = urllib.request.Request(
        url,
        headers={
            "User-Agent": "MiraiCinema/0.1 local metadata indexer",
            **(headers or {}),
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=15) as response:
            return json.loads(response.read().decode("utf-8"))
    except (urllib.error.URLError, TimeoutError, json.JSONDecodeError):
        return {}


def parse_json_object(text: str) -> dict[str, Any]:
    text = text.strip()
    if text.startswith("```"):
        text = re.sub(r"^```(?:json)?", "", text).strip()
        text = re.sub(r"```$", "", text).strip()
    try:
        value = json.loads(text)
        return value if isinstance(value, dict) else {}
    except json.JSONDecodeError:
        start = text.find("{")
        end = text.rfind("}")
        if start >= 0 and end > start:
            value = json.loads(text[start : end + 1])
            return value if isinstance(value, dict) else {}
    return {}


def remove_noise(title: str) -> str:
    parts = [part for part in re.split(r"[\s._-]+", title) if part]
    filtered = [part for part in parts if part.lower() not in NOISE_TOKENS]
    return " ".join(filtered).strip()


def has_series_hint(path: str) -> bool:
    lowered = path.lower()
    return bool(
        re.search(r"(?i)(season|series|s\d{1,2}|第\d{1,2}[季部]|第\d{1,3}[集话話])", lowered)
    )


def season_from_path(path: str) -> int | None:
    match = re.search(r"(?i)(?:season[\s._-]*(\d{1,2})|s(\d{1,2})|第(\d{1,2})[季部])", path)
    if not match:
        return None
    return int(next(group for group in match.groups() if group))


def contains_cjk(text: str) -> bool:
    return bool(re.search(r"[\u3400-\u9fff]", text or ""))


def to_int(value: Any) -> int | None:
    if value in (None, ""):
        return None
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def year_from_date(value: str) -> int | None:
    match = RELEASE_YEAR_RE.search(value or "")
    return int(match.group(1)) if match else None


def normalize_title(value: str) -> str:
    return re.sub(r"\W+", "", (value or "").lower(), flags=re.UNICODE)


def unique_strings(values: list[Any]) -> list[str]:
    result: list[str] = []
    seen: set[str] = set()
    for value in values:
        text = str(value or "").strip()
        key = text.lower()
        if text and key not in seen:
            seen.add(key)
            result.append(text)
    return result


def env_int(
    name: str,
    default: int,
    *,
    minimum: int | None = None,
    maximum: int | None = None,
) -> int:
    raw = os.getenv(name, "").strip()
    try:
        value = int(raw) if raw else default
    except ValueError:
        value = default
    if minimum is not None:
        value = max(minimum, value)
    if maximum is not None:
        value = min(maximum, value)
    return value


def llm_limiter(config: MetadataConfig) -> RpmLimiter:
    key = (config.llm_base_url, config.llm_model, config.llm_rpm)
    with _llm_limiters_lock:
        limiter = _llm_limiters.get(key)
        if limiter is None:
            limiter = RpmLimiter(config.llm_rpm)
            _llm_limiters[key] = limiter
        return limiter


def pick_label(labels: dict[str, Any], keys: list[str]) -> str:
    lowered = {key.lower(): value for key, value in labels.items()}
    for key in keys:
        label = lowered.get(key.lower())
        if label and label.get("value"):
            return str(label["value"])
    return ""


def pick_description(descriptions: dict[str, Any]) -> str:
    return pick_label(descriptions, ["zh-cn", "zh-hans", "zh", "en"])


def commons_image_url(file_name: str) -> str:
    return "https://commons.wikimedia.org/wiki/Special:Redirect/file/" + urllib.parse.quote(
        file_name
    )


def looks_like_bearer(token: str) -> bool:
    return token.startswith("eyJ") or token.count(".") >= 2


def compact_tmdb(detail: dict[str, Any]) -> dict[str, Any]:
    return {
        "id": detail.get("id"),
        "title": detail.get("title") or detail.get("name"),
        "original_title": detail.get("original_title") or detail.get("original_name"),
        "release_date": detail.get("release_date") or detail.get("first_air_date"),
        "poster_path": detail.get("poster_path"),
        "overview": detail.get("overview"),
    }


def utc_now() -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())

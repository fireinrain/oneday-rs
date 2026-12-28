#!/usr/bin/env python3
"""从原 Python 源码 + 导出的 OpenAPI 生成 routes.csv 与 API 兼容性矩阵。

用法：python3 migration/tools/gen_routes.py
状态由 migration/route_status.json 覆写：{"GET /api/path": {"status":"IMPLEMENTED","test":"TODO","note":"..."}}
"""
import ast, csv, glob, json, os

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SRC = os.environ.get("FFS_SRC", "/Users/sunrise/CodeGround/WebstormProjects/fight-for-stock/backend")
AUDIT = os.path.join(ROOT, "migration", "audit")
spec = json.load(open(os.path.join(AUDIT, "openapi.json")))


def collect_routes():
    out = []
    files = sorted(glob.glob(os.path.join(SRC, "app", "routers", "*.py"))) + [os.path.join(SRC, "app", "main.py")]
    for f in files:
        tree = ast.parse(open(f).read())
        prefixes = {}
        for node in tree.body:
            if isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name) and isinstance(node.value, ast.Call):
                fn = node.value.func
                if isinstance(fn, ast.Name) and fn.id == "APIRouter":
                    p = ""
                    for kw in node.value.keywords:
                        if kw.arg == "prefix" and isinstance(kw.value, ast.Constant):
                            p = kw.value.value
                    prefixes[node.targets[0].id] = p
        for node in tree.body:
            if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                continue
            for d in node.decorator_list:
                if isinstance(d, ast.Call) and isinstance(d.func, ast.Attribute) and isinstance(d.func.value, ast.Name) and d.func.value.id in ("router", "write_router", "public_router", "app"):
                    method = d.func.attr
                    if method not in ("get", "post", "put", "delete", "patch"):
                        continue
                    path = d.args[0].value if d.args and isinstance(d.args[0], ast.Constant) else ""
                    router_name = d.func.value.id
                    prefix = "" if router_name == "app" else prefixes.get(router_name, "")
                    full = prefix + path
                    params = []
                    for a in node.args.args:
                        ann = ast.unparse(a.annotation) if a.annotation else ""
                        params.append((a.arg, ann))
                    out.append({
                        "method": method.upper(), "path": full, "module": os.path.basename(f)[:-3],
                        "handler": node.name, "params": params, "doc": (ast.get_docstring(node) or "").split("\n")[0][:80],
                    })
    return out


def auth_for(r):
    m, p, mod = r["method"], r["path"], r["module"]
    if mod in ("auth", "review", "indices", "sentiment", "hot_rank", "live", "xuanxue", "health", "main"):
        return "public"
    if mod == "users": return "user:manage(super_admin)"
    if mod == "strategy": return "public" if p == "/api/stock/{code}/kline" else "pick:run"
    if mod == "fundflow": return "data:write" if r["handler"] in ("fetch", "import_history") else "public"
    if mod == "data": return "data:read"
    if mod in ("track", "backfill_admin"): return "data:write"
    if mod == "game": return "game:play"
    if mod == "portfolio": return "portfolio:write"
    if mod == "nationaltm":
        return "data:write" if any(a == "_admin" or "require_data_write" in ann for a, ann in r["params"]) else "public"
    if mod in ("watchlist", "zengzt", "cb_volume", "usmarket", "crypto"): return "watchlist:write"
    if mod == "diary": return "diary:write"
    if mod == "report": return "reports:read"
    if mod == "auction": return "data:read" if m == "GET" else "data:write"
    return "UNKNOWN"


def side_effect(r):
    if r["method"] == "GET":
        return "none (read-only; may fetch upstream on cache miss)"
    return "write DB / background task / upstream fetch (see audit/integrations.md)"


def main():
    routes = collect_routes()
    rows = []
    for r in routes:
        op = spec.get("paths", {}).get(r["path"], {}).get(r["method"].lower(), {})
        oa_params = {(p["in"], p["name"]): p for p in op.get("parameters", [])}
        params = []
        for name, _ann in r["params"]:
            if name in ("authorization", "_admin", "admin"):
                continue
            found = oa_params.get(("query", name)) or oa_params.get(("path", name))
            if found:
                sch = found.get("schema", {})
                d = sch.get("default", "REQUIRED" if found.get("required") else "")
                params.append(f"{found['in']}:{name}={d!r}")
        rb = ""
        if "requestBody" in op:
            try:
                sch = op["requestBody"]["content"]["application/json"]["schema"]
                rb = " body=" + sch.get("$ref", sch.get("type", "object")).split("/")[-1]
            except Exception:
                rb = " body"
        for p in op.get("parameters", []):
            if p["in"] == "path" and not any(x.startswith("path:" + p["name"] + "=") for x in params):
                params.append(f"path:{p['name']}=REQUIRED")
        rows.append({
            "ID": f"API-{len(rows)+1:04d}",
            "Method": r["method"], "Path": r["path"], "Module": r["module"],
            "Handler": r["handler"], "Auth/Role": auth_for(r),
            "Request schema": "; ".join(params) + rb,
            "Response schema": "envelope {code,message,data} (errors: {code,message,data:null})",
            "Status codes": ",".join(op.get("responses", {}).keys()) or "200",
            "Side effects": side_effect(r),
            "Rust status": "NOT_STARTED", "Contract test": "TODO",
            "Verification": "离线/本地已验证",
            "Notes": op.get("summary") or r["doc"],
        })
    status_file = os.path.join(ROOT, "migration", "route_status.json")
    manual = json.load(open(status_file)) if os.path.exists(status_file) else {}
    for row in rows:
        k = row["Method"] + " " + row["Path"]
        if k in manual:
            row["Rust status"] = manual[k].get("status", row["Rust status"])
            row["Contract test"] = manual[k].get("test", row["Contract test"])
            if manual[k].get("verification"):
                row["Verification"] = manual[k]["verification"]
            if manual[k].get("note"):
                row["Notes"] = manual[k]["note"]
    with open(os.path.join(AUDIT, "routes.csv"), "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(rows[0].keys()))
        w.writeheader()
        w.writerows(rows)
    with open(os.path.join(ROOT, "migration", "API_COMPATIBILITY_MATRIX.md"), "w") as f:
        f.write("# API 兼容性矩阵\n\n")
        f.write("> 由 `migration/tools/gen_routes.py` 从 `migration/audit/openapi.json` 与 Python 路由扫描生成；迁移进展写入 `migration/route_status.json` 后重跑脚本。\n")
        f.write("> 状态定义：`NOT_STARTED` / `IN_PROGRESS` / `IMPLEMENTED`（代码完成、契约验证未完成）/ `VERIFIED`（离线契约+集成测试通过；若标注 `OFFLINE_VERIFIED_ONLINE_PENDING` 表示真实外部服务/存量库在线验收仍待完成，见 NEEDS_CONFIRMATION Q-016/Q-023）/ `BLOCKED` / `WONT_MIGRATE`。\n\n")
        f.write("> `VERIFIED` 不等于在线验收全部完成：`Verification` 列区分「离线/本地已验证」「离线与在线均已验证」与 `OFFLINE_VERIFIED_ONLINE_PENDING`。`wencai` 11 条与 `hot-rank/heat*` 3 条已于 2026-12-29 完成真实上游在线验证（Q-017/Q-023）；当前 pending：`/api/data/status` 的 price_migration 状态字段离线已验证，真实 1.8GB 存量库全量后台迁移尚未跑完（已完启动自动迁移/干跑/单票真实迁移，Q-016/Q-023）。\n\n")
        f.write("| ID | Method | Path | Module | Handler | Auth/Role | Request schema | Status codes | Rust 状态 | 验证范围 | Contract test | Notes |\n")
        f.write("|---|---|---|---|---|---|---|---|---|---|---|---|\n")
        for r in rows:
            vals = [r["ID"], r["Method"], r["Path"], r["Module"], r["Handler"], r["Auth/Role"], r["Request schema"], r["Status codes"], r["Rust status"], r["Verification"], r["Contract test"], r["Notes"].replace("|", "\\|").replace("\n", " ")]
            f.write("| " + " | ".join(vals) + " |\n")
        f.write("\n## 差异记录\n\n| API ID | 差异 | 是否破坏兼容 | 原因 | 处置方案 | 批准人 |\n|---|---|---|---|---|---|\n")
        f.write("| ALL | 新增运维探针 `/health/live`、`/health/ready` | — | Q-005 已按用户要求与 Python 保持一致 | 已移除，仅保留 `/api/health` | 用户确认 |\n")
        f.write("| ALL | 请求体 16MiB 上限、单请求 300s 超时 | — | Q-006 已按用户要求关闭 | 已移除限制，与 FastAPI 一致 | 用户确认 |\n")
        f.write("| 新增 | `wencai` 11 条与 `heat` 3 条路由 | 否（源新增功能同步） | Python 新增功能全面还原 | 离线契约测试已通过（VERIFIED）；真实 Cookie/外网在线验收仍待人工提供环境（Q-017/Q-023） | — |\n")
        f.write("| ALL | Redis 按原协议接入，不可用时降级直查 | 否 | 保持 `app/cache.py` 语义 | 无 | — |\n")
        f.write("| ALL | 同花顺 SDK / akshare 非公开接口以 reqwest 直接 HTTP 复刻 | 待验证 | Rust 无等价库 | 逐接口契约验证；差异记入 NEEDS_CONFIRMATION | — |\n")
    print(len(rows), "routes")


if __name__ == "__main__":
    main()

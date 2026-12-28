/**
 * 问财问句格式的轻量前端校验。
 *
 * 上游解析器对「市值大于100亿小于300」这类区间比较中省略第二个单位的写法会解析失败并返回空结果，
 * 官网入口会自动兼容。这里在前端直接识别并提示用户补全单位，而不是静默改写用户的问句。
 */

export interface WencaiRangeIssue {
  /** 命中的原始区间片段 */
  original: string
  /** 补全单位后的建议写法 */
  suggestion: string
  /** 应补全的单位 */
  missingUnit: string
}

const CMP = String.raw`(?:大于等于|小于等于|不小于|不大于|不低于|不高于|不超过|不少于|不多于|大于|小于|超过|低于|高于|不足|多于|少于|>=|<=|>|<|≥|≤)`
const UNIT = String.raw`(?:亿元?|万元?|千元?|元|%|％|倍)`

// 双比较区间，例如「大于100亿小于300」；第二段可选单位在第 4 分组。
const CMP_RANGE_SOURCE = String.raw`((?:${CMP})\s*\d+(?:\.\d+)?\s*${UNIT})(\s*[，,、；;]?\s*(?:且|并且|而且)?\s*(?:${CMP})\s*)(\d+(?:\.\d+)?)(${UNIT})?`
// 到/至区间，例如「在100亿到300之间」；单位在第 2 分组，第二段可选单位在第 5 分组。
const BETWEEN_RANGE_SOURCE = String.raw`((?:在)?\s*\d+(?:\.\d+)?\s*)(${UNIT})(\s*(?:到|至)\s*)(\d+(?:\.\d+)?)(${UNIT})?`

const UNIT_SUFFIX_RE = new RegExp(`${UNIT}$`)

/** 找出问句中区间比较省略第二个单位的位置；没有问题时返回空数组。 */
export function findWencaiRangeIssues(text: string): WencaiRangeIssue[] {
  const out: WencaiRangeIssue[] = []
  if (!text) return out

  for (const m of text.matchAll(new RegExp(CMP_RANGE_SOURCE, 'g'))) {
    const [original, first = '', connector = '', num = '', unit = ''] = m
    if (unit) continue
    const u = first.match(UNIT_SUFFIX_RE)?.[0]
    if (!u) continue
    out.push({
      original,
      suggestion: first + connector + num + u,
      missingUnit: u,
    })
  }

  for (const m of text.matchAll(new RegExp(BETWEEN_RANGE_SOURCE, 'g'))) {
    const [original, prefix = '', firstUnit = '', connector = '', num = '', unit = ''] = m
    if (unit) continue
    out.push({
      original,
      suggestion: prefix + firstUnit + connector + num + firstUnit,
      missingUnit: firstUnit,
    })
  }

  return out
}

/** 生成给用户看的提示文案。 */
export function wencaiRangeIssueMessage(issue: WencaiRangeIssue): string {
  return `区间「${issue.original}」中的第二个数值缺少单位「${issue.missingUnit}」，建议改为「${issue.suggestion}」`
}

/** 按建议一次性补全问句中所有缺失的单位；无问题时原样返回。 */
export function fixWencaiRangeIssues(text: string): string {
  let out = text
  for (let i = 0; i < 20; i++) {
    const issue = findWencaiRangeIssues(out)[0]
    if (!issue) break
    const idx = out.indexOf(issue.original)
    if (idx < 0) break
    out = out.slice(0, idx) + issue.suggestion + out.slice(idx + issue.original.length)
  }
  return out
}
export interface WencaiTopNResult {
  /** 去掉尾部「前 N 个」后的问句 */
  question: string
  /** 实际用于每页条数的值（已按单页上限 100 收敛）；未识别时为 null */
  topN: number | null
  /** 用户输入的原始 N；未识别时为 null */
  requested: number | null
  /** 被识别出的后缀片段（如「前 50 个」）；未识别时为 null */
  rawSuffix: string | null
}

/** 问财单页上限（与后端 MaxPerPage 一致）。 */
export const WENCAI_MAX_PER_PAGE = 100

// 问句末尾的「前 N 个/只/条/名/位/支（股票/个股/结果）」写法：
// 前面需有管道、逗号、分号、顿号或空白分隔，避免误伤「前50个交易日」等句中条件。
const TOP_N_SUFFIX_RE = /(?:\s*[|｜,，;；、]\s*|\s+)前\s*([1-9]\d{0,3})\s*(?:个|只|条|名|位|支)?(?:股票|个股|结果)?\s*[。.]?\s*$/

/**
 * 识别并去掉问句末尾的「前 N 个」数量后缀。
 * 示例：`非亏损|前 50 个` → question=`非亏损`，topN=50。
 * 若去掉后缀后问句为空，则视为未识别，保留原文。
 */
export function extractWencaiTopN(raw: string): WencaiTopNResult {
  const text = raw.trim()
  const m = text.match(TOP_N_SUFFIX_RE)
  if (!m) return { question: text, topN: null, requested: null, rawSuffix: null }
  const question = text.slice(0, text.length - m[0].length).trim()
  if (!question) return { question: text, topN: null, requested: null, rawSuffix: null }
  const requested = Number(m[1])
  return {
    question,
    topN: Math.min(requested, WENCAI_MAX_PER_PAGE),
    requested,
    rawSuffix: m[0].trim(),
  }
}

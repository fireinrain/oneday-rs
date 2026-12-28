<script setup lang="ts">
import { ref } from 'vue'
import { api, type WencaiFavorite, type WencaiQueryType } from '../api'
import { findWencaiRangeIssues, wencaiRangeIssueMessage } from '../utils/wencaiQuestion'

const props = defineProps<{
  items: WencaiFavorite[]
  loading: boolean
  error: string
}>()

const emit = defineEmits<{
  (e: 'run', question: string, queryType: WencaiQueryType): void
  (e: 'removed', id: number): void
  (e: 'subscribed', payload: { id: number; warning?: string }): void
  (e: 'refresh'): void
}>()

const TYPE_LABEL: Record<string, string> = { stock: 'A股', zhishu: '指数', fund: '基金' }

const removingId = ref<number | null>(null)
const subscribingId = ref<number | null>(null)
const notice = ref<{ text: string; kind: 'info' | 'warn' | 'err' } | null>(null)

function errMsg(e: any): string {
  return e?.message || '操作失败，请稍后重试'
}

async function remove(f: WencaiFavorite) {
  if (removingId.value) return
  if (!window.confirm(`删除收藏「${f.question}」？`)) return
  removingId.value = f.id
  notice.value = null
  try {
    await api.wencaiDeleteFavorite(f.id)
    emit('removed', f.id)
  } catch (e: any) {
    notice.value = { text: errMsg(e), kind: 'err' }
  } finally {
    removingId.value = null
  }
}

async function subscribe(f: WencaiFavorite) {
  if (subscribingId.value) return
  const issues = findWencaiRangeIssues(f.question)
  if (issues.length) {
    notice.value = { text: `问句格式有问题：${wencaiRangeIssueMessage(issues[0])}`, kind: 'err' }
    return
  }
  subscribingId.value = f.id
  notice.value = null
  try {
    const res = await api.wencaiCreateSubscription({ question: f.question, query_type: 'stock' })
    emit('subscribed', { id: res.item.id, warning: res.warning })
  } catch (e: any) {
    notice.value = { text: errMsg(e), kind: 'err' }
  } finally {
    subscribingId.value = null
  }
}

function run(f: WencaiFavorite) {
  const t = f.query_type === 'zhishu' || f.query_type === 'fund' ? f.query_type : 'stock'
  emit('run', f.question, t)
}
</script>

<template>
  <div class="wf">
    <div class="panel wf-head">
      <div>
        <div class="wf-title">我的收藏 <span class="muted wf-count">{{ props.items.length }}</span></div>
        <div class="wf-sub">把常用的问句存下来，随时一键重跑；A 股问句还可以进一步设为策略订阅，收盘后自动选股。</div>
      </div>
      <button class="ghost sm" :disabled="props.loading" @click="emit('refresh')">↻ 刷新</button>
    </div>

    <div v-if="notice" class="panel wf-note" :class="notice.kind" role="alert">
      <span>{{ notice.text }}</span>
      <button class="wf-x" title="关闭" @click="notice = null">×</button>
    </div>

    <div v-if="props.error" class="panel wf-note err" role="alert">
      <span>{{ props.error }}</span>
      <button class="ghost sm" @click="emit('refresh')">重试</button>
    </div>

    <div v-if="props.loading && !props.items.length" class="panel wf-empty">
      <span class="spin" /> 正在加载收藏…
    </div>

    <div v-else-if="!props.items.length && !props.error" class="panel wf-empty">
      <div class="wf-empty-icon">☆</div>
      <div class="wf-empty-title">还没有收藏的问句</div>
      <div class="wf-empty-sub">到「问财选股」输入问句后，点搜索框下方的「☆ 收藏问句」即可保存；收藏后可在这里一键重跑或设为策略订阅。</div>
    </div>

    <div v-else class="wf-list">
      <div v-for="f in props.items" :key="f.id" class="panel wf-card">
        <div class="wf-card-main">
          <div class="wf-card-top">
            <span class="pill" :class="{ accent: f.query_type === 'stock' }">{{ TYPE_LABEL[f.query_type] || f.query_type }}</span>
            <button class="wf-q" :title="`点击立即查询：${f.question}`" @click="run(f)">{{ f.question }}</button>
          </div>
          <div class="wf-meta muted">
            <span>收藏于 {{ (f.created_at || '').slice(0, 10) }}</span>
            <span v-if="f.note"> · {{ f.note }}</span>
          </div>
        </div>
        <div class="wf-actions">
          <button class="ghost sm" @click="run(f)">▶ 查询</button>
          <button
            v-if="f.query_type === 'stock'"
            type="button"
            class="ghost sm"
            :disabled="subscribingId === f.id"
            title="每个交易日收盘后自动运行，结果存入策略订阅"
            @click="subscribe(f)"
          >
            <span v-if="subscribingId === f.id" class="spin" />
            {{ subscribingId === f.id ? '校验中…' : '＋ 设为订阅' }}
          </button>
          <span v-else class="muted wf-tip" title="策略订阅仅支持 A 股问句">仅 A 股可订阅</span>
          <button class="ghost sm wf-del" :disabled="removingId === f.id" @click="remove(f)">
            {{ removingId === f.id ? '删除中…' : '删除' }}
          </button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.wf { display: flex; flex-direction: column; gap: 14px; }
.wf-head { display: flex; align-items: flex-start; justify-content: space-between; gap: 12px; padding: 16px 18px; }
.wf-title { font-size: 16px; font-weight: 700; }
.wf-count { font-size: 12px; font-weight: 500; margin-left: 4px; }
.wf-sub { margin-top: 5px; font-size: 12.5px; color: var(--text-dim); line-height: 1.6; }
.wf-note { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 10px 14px; font-size: 13px; line-height: 1.6; border-color: var(--border); }
.wf-note.warn { border-color: color-mix(in srgb, #d99a1f 45%, var(--border)); background: color-mix(in srgb, #d99a1f 9%, var(--panel)); color: #e5b45a; }
.wf-note.err { border-color: color-mix(in srgb, var(--down) 45%, var(--border)); background: color-mix(in srgb, var(--down) 8%, var(--panel)); color: var(--down); }
.wf-x { background: transparent; border: none; color: inherit; font-size: 16px; cursor: pointer; padding: 0 4px; opacity: 0.75; }
.wf-x:hover { opacity: 1; }
.wf-empty { padding: 42px 20px; text-align: center; color: var(--text-dim); font-size: 13px; }
.wf-empty-icon { font-size: 30px; color: var(--accent); margin-bottom: 8px; }
.wf-empty-title { font-size: 15px; font-weight: 600; color: var(--text); margin-bottom: 6px; }
.wf-empty-sub { max-width: 520px; margin: 0 auto; line-height: 1.7; }
.wf-list { display: flex; flex-direction: column; gap: 10px; }
.wf-card { display: flex; align-items: center; justify-content: space-between; gap: 14px; padding: 13px 16px; transition: border-color 0.15s; }
.wf-card:hover { border-color: color-mix(in srgb, var(--accent) 45%, var(--border)); }
.wf-card-main { min-width: 0; flex: 1; }
.wf-card-top { display: flex; align-items: center; gap: 8px; min-width: 0; }
.wf-q {
  background: transparent; border: none; padding: 0; text-align: left; cursor: pointer;
  color: var(--text); font-size: 14px; font-weight: 600; line-height: 1.5;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0;
}
.wf-q:hover { color: var(--accent); }
.wf-meta { margin-top: 4px; font-size: 11.5px; }
.wf-actions { display: flex; align-items: center; gap: 8px; flex: none; }
.wf-actions .sm { font-size: 12px; padding: 5px 10px; white-space: nowrap; }
.wf-del:hover { border-color: var(--down); color: var(--down); }
.wf-tip { font-size: 11.5px; white-space: nowrap; }
@media (max-width: 760px) {
  .wf-card { flex-direction: column; align-items: stretch; }
  .wf-actions { flex-wrap: wrap; }
}
</style>
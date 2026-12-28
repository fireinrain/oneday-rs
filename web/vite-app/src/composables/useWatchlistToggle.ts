// 自选切换（+自选 / 已自选）的统一实现。
//
// 为什么抽出来：涨停池、炸板池、跌停池、盘口异动、昨日涨停今日表现、涨停跟踪、
// 曾涨停、可转债这八九处列表此前各自复制了一份 addToWatchlist + addedCodes/addingCodes，
// 现在又都要支持「再点一次移除」，再逐页改就会抄成十几份、且必然有页面漏改或
// 状态语义不一致（比如某页移除了、另一页仍显示「已加」）。
//
// 语义：
// - 按 **code** 记状态，不按行。盘口异动/跟踪池里同一只票会有多条记录（不同时间/不同涨停日），
//   点任意一条，其余同 code 的行必须同步变成同一状态，否则用户会重复点、误以为没生效。
// - 状态来源是**服务端自选列表**（不是组件本地猜的），所以首次使用会拉一次
//   `/api/watchlist`，之后靠本地缓存 + 自身操作增量维护，跨页面切换也不会显示错。
// - 已存在则移除：`Remove` 是按 watchlist_id 删的，而同一 code 可能在多个分组里
//   对应多条记录，所以移除时要把该 code 的**所有**记录一起删（否则会残留）。
// - 模块级单例：同一 code 在不同页面共享同一份状态，任何页面操作后其它页面都一致。
import { computed, onScopeDispose, ref } from 'vue'
import { api } from '../api'

/** 每个 code 对应的自选记录 id 集合；空集合表示「不在自选」。 */
const idsByCode = ref<Map<string, number[]>>(new Map())
const pendingCodes = ref<Set<string>>(new Set())
/** 最近一次操作结果文案，页面可选地渲染出来。 */
const note = ref('')
/** note 是否是错误提示：错误不自动消失，成功提示几秒后自动收起。 */
const noteIsError = ref(false)
/** 写入 note 的归属页面；只有该页面能看到这条提示，避免切页后提示残留。 */
const noteOwner = ref<unknown>(null)
/** 成功提示的自动收起定时器。 */
let noteTimer: ReturnType<typeof setTimeout> | null = null

const NOTE_AUTO_CLEAR_MS = 4000

function clearNoteTimer() {
  if (noteTimer !== null) {
    clearTimeout(noteTimer)
    noteTimer = null
  }
}

let loadingPromise: Promise<void> | null = null

/**
 * 清洗提示文案：去掉首尾空白与不可见的零宽字符。
 * 用作 v-if 判定依据，保证「只有空白/零宽字符」的文案不会被渲染成空心提示框。
 */
function cleanNoteText(s: string): string {
  // eslint-disable-next-line no-control-regex
  return s.replace(/[\u200b\u200c\u200d\ufeff\u00a0]/g, ' ').trim()
}

/** 拉全量自选列表并重建 code → ids 索引。并发调用会复用同一个 Promise。 */
function ensureLoaded(): Promise<void> {
  if (!loadingPromise) {
    loadingPromise = api
      .watchlistGet()
      .then((r) => {
        const next = new Map<string, number[]>()
        for (const it of r.items || []) {
          const arr = next.get(it.code)
          if (arr) arr.push(it.id)
          else next.set(it.code, [it.id])
        }
        idsByCode.value = next
      })
      .catch(() => {
        // 拉取失败不阻塞交互：置空索引，后续操作失败会再报错给用户。
        idsByCode.value = new Map()
      })
      .finally(() => {
        loadingPromise = null
      })
  }
  return loadingPromise
}

/** 外部（如自选页增删后）重建索引，避免本模块缓存与服务端脱节。 */
export function syncWatchlist() {
  idsByCode.value = new Map()
  loadingPromise = null
  return ensureLoaded()
}

function setPending(code: string, on: boolean) {
  const next = new Set(pendingCodes.value)
  if (on) next.add(code)
  else next.delete(code)
  pendingCodes.value = next
}

async function add(code: string, name: string): Promise<void> {
  const r = await api.watchlistAdd(code, name)
  const next = new Map(idsByCode.value)
  next.set(code, [r.id])
  idsByCode.value = next
}

async function remove(code: string, name: string): Promise<void> {
  const ids = idsByCode.value.get(code) || []
  if (!ids.length) {
    // 索引与服务端不同步（可能在别处加过）：先同步再删一次。
    await ensureLoaded()
    return remove(code, name)
  }
  // 逐个删：同一 code 可能因分属多个分组而有多条记录，全删才算「移除自选」。
  for (const wid of ids) {
    await api.watchlistRemove(wid)
  }
  const next = new Map(idsByCode.value)
  next.delete(code)
  idsByCode.value = next
}

export function useWatchlistToggle() {
  // 每个页面实例一个 owner 标识：note 只对写入它的页面可见。
  // 这样在 A 页点了 +自选，切到 B 页不会莫名其妙冒出一条红框提示。
  const owner = Symbol('watchlist-note-owner')

  // 首次使用即加载，保证「已自选」状态从一开始就是真值而不是「未加载=没加」。
  void ensureLoaded()

  const isAdded = (code: string) => idsByCode.value.has(code)
  const isPending = (code: string) => pendingCodes.value.has(code)
  /** 按钮文案统一在这里定，避免各页面各写一套 ternary。 */
  const labelFor = (code: string) =>
    isPending(code) ? '处理中…' : isAdded(code) ? '已自选' : '+自选'

  function setNote(text: string, isError = false) {
    clearNoteTimer()
    noteOwner.value = owner
    note.value = text
    noteIsError.value = isError
    // 成功提示自动收起，避免一条「已加入自选」永远挂在页面上；
    // 错误提示保留，等用户看到后由下一次操作覆盖。
    if (cleanNoteText(text) && !isError) {
      noteTimer = setTimeout(() => {
        if (noteOwner.value === owner) {
          noteOwner.value = null
          note.value = ''
          noteIsError.value = false
        }
        noteTimer = null
      }, NOTE_AUTO_CLEAR_MS)
    }
  }

  async function toggle(code: string, name = '') {
    if (!code || pendingCodes.value.has(code)) return
    setPending(code, true)
    setNote('')
    const wasAdded = idsByCode.value.has(code)
    try {
      if (wasAdded) await remove(code, name)
      else await add(code, name)
      setNote(`${name || code}（${code}）已${wasAdded ? '移出' : '加入'}自选`)
    } catch (e: any) {
      setNote(`${wasAdded ? '移除' : '加入'}自选失败（${code}）：${e?.message || '网络错误'}`, true)
    } finally {
      setPending(code, false)
    }
  }

  // 页面卸载时丢弃本页提示，避免模块级状态把旧文案带到下一次挂载。
  onScopeDispose(() => {
    clearNoteTimer()
    if (noteOwner.value === owner) {
      noteOwner.value = null
      note.value = ''
      noteIsError.value = false
    }
  })

  return {
    /** 可直接绑定到按钮的文案 */
    labelFor,
    isAdded,
    isPending,
    toggle,
    /**
     * 本页最近一次操作结果。只有写入它的页面能看到，且一律清洗：
     * 去掉首尾空白与零宽字符（\u200b / \u200c / \u200d / \ufeff），
     * 空白值返回空串，页面用 v-if 判断时不会渲染出一个「只有边框没有文字」的空线框。
     */
    note: computed(() =>
      noteOwner.value === owner ? cleanNoteText(note.value) : '',
    ),
    /** 本页提示是否是错误（页面可据此决定用错误配色还是正常配色） */
    noteIsError: computed(() => (noteOwner.value === owner ? noteIsError.value : false)),
    /** 页面有「重新查询」等动作时清掉旧提示，避免上一轮的结果残留 */
    clearNote: () => {
      clearNoteTimer()
      if (noteOwner.value === owner) {
        note.value = ''
        noteIsError.value = false
      }
    },
    sync: syncWatchlist,
  }
}
import { computed, ref } from 'vue'
import { api } from './api'

const TOKEN_KEY = 'ffs-token'
const EMAIL_KEY = 'ffs-email'
const PERM_KEY = 'ffs-permissions'
const ROLE_KEY = 'ffs-role'
const NAME_KEY = 'ffs-display-name'

export type Role = 'guest' | 'super_admin' | 'admin' | 'viewer'

export const token = ref<string>(localStorage.getItem(TOKEN_KEY) || '')
export const email = ref<string>(localStorage.getItem(EMAIL_KEY) || '')
export const displayName = ref<string>(localStorage.getItem(NAME_KEY) || '')
export const role = ref<Role>((localStorage.getItem(ROLE_KEY) as Role) || (token.value ? 'admin' : 'guest'))
export const permissions = ref<string[]>(((): string[] => {
  try { return JSON.parse(localStorage.getItem(PERM_KEY) || '[]') } catch { return [] }
})())

/** 已登录（任意角色）——保留旧名以兼容既有调用点 */
export const isAdmin = computed(() => role.value !== 'guest')
export const isSuperAdmin = computed(() => role.value === 'super_admin')

/** 是否具备某权限点 */
export function can(perm: string): boolean {
  return permissions.value.includes(perm)
}

export const ROLE_LABEL: Record<Role, string> = {
  guest: '游客',
  super_admin: '超级管理员',
  admin: '管理员',
  viewer: '只读观察员',
}

/** 需登录的页面 → 所需权限点。公开页面不在此列。 */
export const PAGE_PERMISSIONS: Record<string, string> = {
  '/pick': 'pick:run',
  '/backtest': 'pick:run',
  '/data': 'data:read',
  '/track': 'data:write',
  '/watchlist': 'watchlist:write',
  '/game': 'game:play',
  '/portfolio': 'portfolio:write',
  '/diary': 'diary:write',
  '/reports': 'reports:read',
}

/** 需登录的页面列表（兼容旧调用） */
export const ADMIN_PAGES = Object.keys(PAGE_PERMISSIONS)

function persist() {
  localStorage.setItem(TOKEN_KEY, token.value)
  localStorage.setItem(EMAIL_KEY, email.value)
  localStorage.setItem(ROLE_KEY, role.value)
  localStorage.setItem(NAME_KEY, displayName.value)
  localStorage.setItem(PERM_KEY, JSON.stringify(permissions.value))
}

function applyPrincipal(r: {
  token?: string
  role: string
  email: string | null
  display_name: string | null
  permissions: string[]
}) {
  if (r.token) token.value = r.token
  email.value = r.email || ''
  displayName.value = r.display_name || ''
  role.value = (r.role as Role) || 'guest'
  permissions.value = r.permissions || []
  persist()
}

export async function login(mail: string, password: string) {
  const r = await api.login(mail, password)
  applyPrincipal(r)
}

export function logout() {
  // 主动吊销服务端会话（失败也不影响本地登出）
  if (token.value) api.logout().catch(() => {})
  token.value = ''
  email.value = ''
  displayName.value = ''
  role.value = 'guest'
  permissions.value = []
  persist()
}

/** 启动时校验本地令牌是否仍然有效，并以服务端下发的角色/权限为准刷新。
 *  并发调用共享同一次请求：App.vue 的 onMounted 与路由守卫会在同一瞬间触发。 */
let _verifyInflight: Promise<void> | null = null
export function verify(): Promise<void> {
  if (_verifyInflight) return _verifyInflight
  _verifyInflight = _doVerify().finally(() => { _verifyInflight = null })
  return _verifyInflight
}

async function _doVerify() {
  if (!token.value) {
    role.value = 'guest'
    permissions.value = []
    return
  }
  try {
    const r = await api.authMe()
    if (r.role && r.role !== 'guest') {
      applyPrincipal(r)
    } else {
      clearLocal()
    }
  } catch {
    clearLocal()
  }
}

function clearLocal() {
  token.value = ''
  email.value = ''
  displayName.value = ''
  role.value = 'guest'
  permissions.value = []
  persist()
}

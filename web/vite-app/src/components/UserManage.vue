<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { api, type Pagination, type RoleOption, type UserItem } from '../api'
import { email, role as myRole } from '../auth'

const users = ref<UserItem[]>([])
const pagination = ref<Pagination>({ page: 1, page_size: 20, total: 0, pages: 1 })
const roles = ref<RoleOption[]>([])
const permLabels = ref<Record<string, string>>({})
const loading = ref(false)
const msg = ref('')
const err = ref('')

const page = ref(1)
const pageSize = ref(20)

async function load() {
  loading.value = true
  err.value = ''
  try {
    const [u, opts] = await Promise.all([
      api.users({ page: page.value, page_size: pageSize.value }),
      api.userRoleOptions(),
    ])
    users.value = u.items
    pagination.value = u.pagination
    roles.value = opts.roles
    permLabels.value = Object.fromEntries(opts.permissions.map((p) => [p.key, p.label]))
  } catch (e: any) {
    err.value = e?.response?.data?.message || e?.message || '加载失败'
  } finally {
    loading.value = false
  }
}

function goPage(p: number) {
  if (p < 1 || p > pagination.value.pages) return
  page.value = p
  load()
}

// ---- 新增 / 编辑弹窗 ----
const editOpen = ref(false)
const editingId = ref<number | null>(null)
const form = ref({ username: '', email: '', password: '', display_name: '', role: 'viewer' })
const saving = ref(false)

function openCreate() {
  editingId.value = null
  form.value = { username: '', email: '', password: '', display_name: '', role: 'viewer' }
  msg.value = ''
  editOpen.value = true
}

function openEdit(u: UserItem) {
  editingId.value = u.id
  form.value = {
    username: u.username, email: u.email, password: '',
    display_name: u.display_name, role: u.role,
  }
  msg.value = ''
  editOpen.value = true
}

async function save() {
  saving.value = true
  msg.value = ''
  try {
    if (editingId.value == null) {
      await api.userCreate({
        username: form.value.username.trim(),
        email: form.value.email.trim(),
        password: form.value.password,
        display_name: form.value.display_name.trim(),
        role: form.value.role,
      })
    } else {
      // 编辑不改用户名/密码：只提交可变更字段
      await api.userUpdate(editingId.value, {
        email: form.value.email.trim(),
        display_name: form.value.display_name.trim(),
        role: form.value.role,
      })
    }
    editOpen.value = false
    await load()
  } catch (e: any) {
    msg.value = e?.response?.data?.message || e?.message || '保存失败'
  } finally {
    saving.value = false
  }
}

async function toggleStatus(u: UserItem) {
  err.value = ''
  try {
    await api.userUpdate(u.id, { status: u.status === 'active' ? 'disabled' : 'active' })
    await load()
  } catch (e: any) {
    err.value = e?.response?.data?.message || e?.message || '操作失败'
  }
}

async function remove(u: UserItem) {
  if (!confirm(`确认删除用户「${u.display_name || u.username}」？此操作不可撤销。`)) return
  err.value = ''
  try {
    await api.userDelete(u.id)
    await load()
  } catch (e: any) {
    err.value = e?.response?.data?.message || e?.message || '删除失败'
  }
}

// ---- 重置密码弹窗 ----
const pwdOpen = ref(false)
const pwdUser = ref<UserItem | null>(null)
const newPwd = ref('')
const pwdMsg = ref('')

function openPwd(u: UserItem) {
  pwdUser.value = u
  newPwd.value = ''
  pwdMsg.value = ''
  pwdOpen.value = true
}

async function submitPwd() {
  if (!pwdUser.value) return
  if (newPwd.value.length < 6) {
    pwdMsg.value = '密码至少 6 位'
    return
  }
  try {
    await api.userResetPassword(pwdUser.value.id, newPwd.value)
    pwdOpen.value = false
  } catch (e: any) {
    pwdMsg.value = e?.response?.data?.message || e?.message || '重置失败'
  }
}

function permLabel(k: string) {
  return permLabels.value[k] || k
}

onMounted(load)
</script>

<template>
  <div>
    <div class="panel mb16">
      <div class="um-head">
        <div>
          <h3 style="margin: 0">用户管理</h3>
          <div class="muted" style="font-size: 12px; margin-top: 4px">
            管理可登录本系统的账号与权限。共 {{ pagination.total }} 个用户。
            <template v-if="myRole === 'super_admin'">仅超级管理员可操作；内置超级管理员不可删除、停用或降权。</template>
          </div>
        </div>
        <div class="um-head-actions">
          <button class="ghost" :disabled="loading" @click="load">刷新</button>
          <button :disabled="loading" @click="openCreate">+ 新增用户</button>
        </div>
      </div>

      <div v-if="err" class="um-err">{{ err }}</div>

      <div class="um-table-wrap">
        <table class="um-table">
          <thead>
            <tr>
              <th>用户</th>
              <th>邮箱</th>
              <th>角色</th>
              <th>状态</th>
              <th>最近登录</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="loading"><td colspan="6" class="muted">加载中…</td></tr>
            <tr v-for="u in users" :key="u.id">
              <td>
                <div class="um-uname">{{ u.display_name || u.username }}</div>
                <div class="muted" style="font-size: 11px">
                  {{ u.username }}
                  <span v-if="u.is_builtin" class="um-tag">内置</span>
                  <span v-if="u.email === email && myRole !== 'guest'" class="um-tag um-me">当前</span>
                </div>
              </td>
              <td class="muted" style="font-size: 12px">{{ u.email }}</td>
              <td><span class="um-role" :class="`role-${u.role}`">{{ u.role_label }}</span></td>
              <td>
                <span class="um-status" :class="u.status === 'active' ? 'on' : 'off'">
                  {{ u.status === 'active' ? '启用' : '已停用' }}
                </span>
              </td>
              <td class="muted" style="font-size: 12px">{{ u.last_login_at || '—' }}</td>
              <td>
                <div class="um-ops">
                  <button class="ghost um-op" @click="openEdit(u)">编辑</button>
                  <button class="ghost um-op" @click="openPwd(u)">重置密码</button>
                  <button class="ghost um-op" :disabled="u.is_builtin" @click="toggleStatus(u)">
                    {{ u.status === 'active' ? '停用' : '启用' }}
                  </button>
                  <button class="ghost um-op danger" :disabled="u.is_builtin" @click="remove(u)">删除</button>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
      </div>

      <div class="um-pager">
        <button class="ghost" :disabled="page <= 1" @click="goPage(page - 1)">上一页</button>
        <span class="muted" style="font-size: 12px">{{ page }} / {{ pagination.pages }}</span>
        <button class="ghost" :disabled="page >= pagination.pages" @click="goPage(page + 1)">下一页</button>
      </div>
    </div>

    <div class="panel mb16">
      <h3>角色与权限说明</h3>
      <div class="muted" style="font-size: 12px; margin-bottom: 10px">
        角色决定可见页面与可执行操作；只读观察员仅能查看复盘数据、每日报告与数据状态。
      </div>
      <div class="um-roles">
        <div v-for="r in roles" :key="r.key" class="um-role-card">
          <div class="um-role-title">
            <span class="um-role" :class="`role-${r.key}`">{{ r.label }}</span>
            <span class="muted" style="font-size: 11px">{{ r.key }}</span>
          </div>
          <div class="um-perms">
            <span v-for="p in r.permissions" :key="p" class="um-perm">{{ permLabel(p) }}</span>
          </div>
        </div>
      </div>
    </div>

    <!-- 新增/编辑弹窗 -->
    <div v-if="editOpen" class="um-mask" @click.self="editOpen = false">
      <div class="um-modal">
        <h3>{{ editingId == null ? '新增用户' : '编辑用户' }}</h3>
        <label class="um-field">
          <span>用户名</span>
          <input v-model="form.username" :disabled="editingId != null" placeholder="登录用户名" />
        </label>
        <label class="um-field">
          <span>邮箱</span>
          <input v-model="form.email" type="email" placeholder="name@example.com" />
        </label>
        <label class="um-field">
          <span>显示名</span>
          <input v-model="form.display_name" placeholder="可选，便于识别" />
        </label>
        <label class="um-field">
          <span>角色</span>
          <select v-model="form.role">
            <option v-for="r in roles" :key="r.key" :value="r.key">{{ r.label }}</option>
          </select>
        </label>
        <label v-if="editingId == null" class="um-field">
          <span>初始密码</span>
          <input v-model="form.password" type="password" placeholder="至少 6 位" />
        </label>
        <div v-if="msg" class="um-err">{{ msg }}</div>
        <div class="um-modal-ops">
          <button class="ghost" @click="editOpen = false">取消</button>
          <button :disabled="saving" @click="save">{{ saving ? '保存中…' : '保存' }}</button>
        </div>
      </div>
    </div>

    <!-- 重置密码弹窗 -->
    <div v-if="pwdOpen" class="um-mask" @click.self="pwdOpen = false">
      <div class="um-modal">
        <h3>重置密码</h3>
        <div class="muted" style="font-size: 12px; margin-bottom: 10px">
          为「{{ pwdUser?.display_name || pwdUser?.username }}」设置新密码，设置后该用户需重新登录。
        </div>
        <label class="um-field">
          <span>新密码</span>
          <input v-model="newPwd" type="password" placeholder="至少 6 位" />
        </label>
        <div v-if="pwdMsg" class="um-err">{{ pwdMsg }}</div>
        <div class="um-modal-ops">
          <button class="ghost" @click="pwdOpen = false">取消</button>
          <button @click="submitPwd">确认重置</button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.um-head {
  display: flex;
  align-items: center;
  gap: 10px;
  justify-content: space-between;
  flex-wrap: wrap;
}
.um-head-actions {
  display: flex;
  align-items: center;
  gap: 4px;
}
.um-err {
  margin-top: 10px;
  padding: 8px 10px;
  border-radius: 6px;
  background: rgba(239, 83, 80, 0.12);
  color: var(--up, #ef5350);
  font-size: 12px;
}
.um-table-wrap {
  margin-top: 14px;
  overflow-x: auto;
}
.um-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 13px;
}
.um-table th,
.um-table td {
  padding: 9px 10px;
  text-align: left;
  border-bottom: 1px solid var(--border, #30363d);
  vertical-align: middle;
}
.um-table th {
  font-size: 12px;
  color: var(--text-dim, #8b949e);
  font-weight: 600;
}
.um-uname {
  font-weight: 600;
}
.um-tag {
  display: inline-block;
  font-size: 10px;
  padding: 1px 5px;
  border-radius: 3px;
  margin-left: 4px;
  background: var(--bg, #21262d);
  color: var(--text-dim, #8b949e);
  border: 1px solid var(--border, #30363d);
}
.um-me {
  color: var(--accent, #58a6ff);
  border-color: var(--accent, #58a6ff);
}
.um-role {
  display: inline-block;
  padding: 2px 8px;
  border-radius: 4px;
  font-size: 12px;
  white-space: nowrap;
}
.role-super_admin {
  background: rgba(163, 113, 247, 0.15);
  color: #b083f5;
}
.role-admin {
  background: rgba(88, 166, 255, 0.15);
  color: var(--accent, #58a6ff);
}
.role-viewer {
  background: rgba(139, 148, 158, 0.15);
  color: var(--text-dim, #8b949e);
}
.um-status {
  font-size: 12px;
}
.um-status.on {
  color: var(--down, #26a69a);
}
.um-status.off {
  color: var(--up, #ef5350);
}
.um-ops {
  display: flex;
  gap: 4px;
  flex-wrap: wrap;
}
.um-op {
  padding: 3px 8px;
  font-size: 11px;
}
.um-op.danger {
  color: var(--up, #ef5350);
}
.um-pager {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-top: 12px;
}
.um-roles {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
  gap: 12px;
}
.um-role-card {
  border: 1px solid var(--border, #30363d);
  border-radius: 8px;
  padding: 12px;
}
.um-role-title {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 10px;
}
.um-perms {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.um-perm {
  font-size: 11px;
  padding: 2px 7px;
  border-radius: 4px;
  background: var(--bg, #21262d);
  color: var(--text-dim, #8b949e);
}
.um-mask {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.55);
  display: flex;
  align-items: center;
  justify-content: center;
  z-index: 1000;
  padding: 16px;
}
.um-modal {
  width: min(420px, 100%);
  background: var(--panel, #161b22);
  border: 1px solid var(--border, #30363d);
  border-radius: 10px;
  padding: 20px;
  box-shadow: 0 12px 40px rgba(0, 0, 0, 0.4);
}
.um-modal h3 {
  margin: 0 0 16px;
}
.um-field {
  display: block;
  margin-bottom: 12px;
}
.um-field > span {
  display: block;
  font-size: 12px;
  color: var(--text-dim, #8b949e);
  margin-bottom: 5px;
}
.um-field input,
.um-field select {
  width: 100%;
  box-sizing: border-box;
  padding: 8px 10px;
  border-radius: 6px;
  border: 1px solid var(--border, #30363d);
  background: var(--bg, #21262d);
  color: var(--text, #e6edf3);
  font-size: 13px;
}
.um-modal-ops {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  margin-top: 18px;
}
</style>

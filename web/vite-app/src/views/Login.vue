<script setup lang="ts">
import { ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { login } from '../auth'

const route = useRoute()
const router = useRouter()

const account = ref('')
const password = ref('')
const loading = ref(false)
const error = ref('')

async function submit() {
  if (!account.value.trim() || !password.value) {
    error.value = '请输入账号和密码'
    return
  }
  loading.value = true
  error.value = ''
  try {
    await login(account.value.trim(), password.value)
    const redirect = typeof route.query.redirect === 'string' ? route.query.redirect : '/review'
    await router.replace(redirect)
  } catch (e) {
    const err = e as { response?: { data?: { detail?: string } }; message?: string }
    error.value = err?.response?.data?.detail || err?.message || '登录失败'
  } finally {
    loading.value = false
  }
}
</script>

<template>
  <div class="login-page">
    <div class="login-bg" aria-hidden="true">
      <span class="blob b1" />
      <span class="blob b2" />
      <span class="grid" />
    </div>

    <div class="login-wrap">
      <section class="hero">
        <div class="brand"><span class="brand-dot" />日盈一个点</div>
        <h1>A 股复盘与选股回测，<br /><span class="grad">一处完成。</span></h1>
        <p class="lead">
          涨停情绪、连板梯队、资金趋势、策略选股与回测、国家队持仓透视、玄学盘局……
        </p>
      </section>

      <section class="card">
        <h2>登录</h2>
        <p class="muted">本系统仅对授权用户开放。</p>
        <form @submit.prevent="submit">
          <label>
            账号
            <input v-model="account" autocomplete="username" placeholder="用户名或邮箱" />
          </label>
          <label>
            密码
            <input v-model="password" type="password" autocomplete="current-password" placeholder="密码" />
          </label>
          <div v-if="error" class="err">{{ error }}</div>
          <button class="submit" type="submit" :disabled="loading">
            {{ loading ? '登录中…' : '进入系统' }}
          </button>
        </form>
        <p class="foot">没有账号？请联系管理员分配。</p>
      </section>
    </div>
  </div>
</template>

<style scoped>
.login-page {
  position: relative;
  min-height: 100vh;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
  background: radial-gradient(1200px 800px at 15% 10%, #101b2d 0%, #0b0f16 45%, #07090d 100%);
  color: var(--text);
}
.login-bg { position: absolute; inset: 0; pointer-events: none; }
.blob {
  position: absolute; border-radius: 50%; filter: blur(90px); opacity: 0.55;
}
.b1 { width: 520px; height: 520px; left: -120px; top: -140px; background: #1f6feb; }
.b2 { width: 460px; height: 460px; right: -100px; bottom: -120px; background: #d29922; opacity: 0.35; }
.grid {
  position: absolute; inset: 0;
  background-image: linear-gradient(rgba(255,255,255,0.035) 1px, transparent 1px),
    linear-gradient(90deg, rgba(255,255,255,0.035) 1px, transparent 1px);
  background-size: 44px 44px;
  mask-image: radial-gradient(ellipse at center, black 30%, transparent 75%);
}
.login-wrap {
  position: relative;
  z-index: 1;
  width: min(1080px, calc(100% - 40px));
  display: grid;
  grid-template-columns: 1.2fr 0.9fr;
  gap: 48px;
  align-items: center;
}
.hero { display: flex; flex-direction: column; gap: 18px; }
.brand { display: flex; align-items: center; gap: 10px; font-weight: 700; letter-spacing: 1px; font-size: 15px; color: #c9d4e3; }
.brand-dot {
  width: 10px; height: 10px; border-radius: 50%;
  background: var(--up); box-shadow: 0 0 14px var(--up);
}
h1 { font-size: clamp(28px, 4vw, 44px); line-height: 1.2; margin: 0; letter-spacing: 0.5px; }
.grad {
  background: linear-gradient(90deg, #58a6ff, #d29922);
  -webkit-background-clip: text; background-clip: text; color: transparent;
}
.lead { color: var(--text-dim); max-width: 480px; line-height: 1.7; margin: 0; }

.card {
  background: rgba(22, 27, 34, 0.72);
  border: 1px solid rgba(255, 255, 255, 0.08);
  border-radius: 18px;
  padding: 28px;
  backdrop-filter: blur(14px);
  box-shadow: 0 24px 60px rgba(0, 0, 0, 0.45);
}
.card h2 { margin: 0 0 4px; font-size: 22px; }
.card .muted { margin: 0 0 18px; font-size: 13px; }
form { display: flex; flex-direction: column; gap: 14px; }
label { display: flex; flex-direction: column; gap: 6px; font-size: 13px; color: var(--text-dim); }
input {
  background: rgba(7, 9, 13, 0.7);
  border: 1px solid var(--border);
  color: var(--text);
  border-radius: 10px;
  padding: 11px 12px;
  font: inherit;
  outline: none;
  transition: border-color 0.15s, box-shadow 0.15s;
}
input:focus { border-color: #58a6ff; box-shadow: 0 0 0 3px rgba(88, 166, 255, 0.18); }
.err { color: #ff7b72; font-size: 13px; }
.submit {
  border: 0; border-radius: 10px; padding: 12px 16px; cursor: pointer;
  font: inherit; font-weight: 600; color: white;
  background: linear-gradient(90deg, #1f6feb, #3b8bff);
  transition: transform 0.08s, filter 0.15s;
}
.submit:hover { filter: brightness(1.08); }
.submit:active { transform: translateY(1px); }
.submit:disabled { opacity: 0.65; cursor: default; }
.foot { margin: 18px 0 0; font-size: 12px; color: var(--text-dim); text-align: center; }

@media (max-width: 860px) {
  .login-wrap { grid-template-columns: 1fr; gap: 28px; }
  .hero h1 { font-size: 28px; }
}
</style>

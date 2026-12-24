<script setup lang="ts">
interface Quote {
  text: string
  author: string
}

const groups: { title: string; quotes: Quote[] }[] = [
  {
    title: '大师名句',
    quotes: [
      { text: '投机如山岳般古老，华尔街没有新事物。', author: '杰西·利弗莫尔' },
      { text: '别人贪婪时我恐惧，别人恐惧时我贪婪。', author: '沃伦·巴菲特' },
      { text: '重要的不是你对市场判断的对错，而是当你判断正确时能赚多少钱，判断错误时能亏多少钱。', author: '乔治·索罗斯' },
      { text: '在别人不关心的地方发现价值，是长期投资者的秘诀。', author: '彼得·林奇' },
      { text: '买入的是公司，不是股价。', author: '费雪' },
      { text: '永远不要问理发师你是否需要理发。', author: '沃伦·巴菲特' },
      { text: '市场先生每天报价，但只看他报价的人才能赚钱。', author: '本杰明·格雷厄姆' },
      { text: '趋势是你唯一的朋友。', author: '追涨杀跌者们的反面教材' },
      { text: '把投资当作一群人玩牌，如果 20 分钟后你还看不出谁是替罪羊，那你就是。', author: '华尔街头号谚语' },
      { text: '我认识的所有人交易中亏损，几乎都是因为不再坚持他们自己的判断。', author: '杰西·利弗莫尔' },
    ],
  },
  {
    title: 'A股箴言',
    quotes: [
      { text: '顺势而为，跟随主流资金，只做最强的那个。', author: '短线心法' },
      { text: '买在分歧，卖在一致。', author: '游资心法' },
      { text: '会买的是徒弟，会卖的是师傅，会空仓的是祖师爷。', author: '散户箴言' },
      { text: '弱水三千，只取一瓢。', author: '股谚' },
      { text: '止损是纪律的生命，活着比赚钱更重要。', author: '风控箴言' },
      { text: '牛市捂股，熊市捂钱，震荡市只做强势。', author: '散户箴言' },
      { text: '大多数人的亏损，源于频繁交易。', author: '散户箴言' },
      { text: '龙头不倒，行情不止；龙头见顶，一切皆虚。', author: '龙头战法' },
      { text: '次日是检验交易正确与否的唯一标准。', author: '短线心法' },
      { text: '情绪高潮顶满天，退潮期里空仓保本钱。', author: '情绪周期' },
      { text: '观三日，知未来；复盘十年，可掌全局。', author: '股谚' },
      { text: '不追高、不杀跌、不满仓、不借钱炒股。', author: '四条铁律' },
      { text: '底部是熬出来的，顶部是疯出来的。', author: '股谚' },
      { text: '大道至简：让别人先赚钱，你再上车。', author: '游资心法' },
      { text: '敬畏市场，尊重趋势，克制贪念。', author: '散户箴言' },
    ],
  },
  {
    title: '游资语录',
    quotes: [
      { text: '永远的七亏一平两胜。', author: '民间智慧' },
      { text: '销户是70%股民的正确选项。', author: '民间智慧' },
      { text: '顶尖高手基本没有性生活。', author: '民间智慧' },
      { text: '凭运气赚的钱凭实力亏回去。', author: '民间智慧' },
      { text: '日盈利10%众，月盈利10%者寡。', author: '游资心法' },
      { text: '仓位解决防守问题，理解力解决进攻问题。', author: '游资心法' },
      { text: '打板比低吸亏得多，梭哈龙头比猥琐发育死得快。', author: '游资心法' },
      { text: '做到千万以上多分仓首板套利推土机。', author: '游资心法' },
      { text: '做到上亿多价值投机-趋势股波段锁仓。', author: '游资心法' },
      { text: '警惕龙头接力上瘾，退潮分化期尤甚！', author: '游资心法' },
      { text: '龙-空-龙', author: '短线纪律' },
      { text: '别竞价接力', author: '短线纪律' },
      { text: '少进股票群', author: '短线纪律' },
      { text: '只要冲高就卖', author: '短线纪律' },
      { text: '成为观空二号', author: '短线纪律' },
      { text: '提高审美少出手', author: '短线纪律' },
      { text: '逆回购是幸福之源', author: '短线纪律' },
      { text: '退潮期我唯唯诺诺，主升浪我重拳出击', author: '短线纪律' },
      { text: '老太监为何比小太监有钱，因为割得早', author: '民间智慧' },
      { text: '留够4000块，因为美团电动车得自己配', author: '民间智慧' },
    ],
  },
]
</script>

<template>
  <div>
    <h1 class="page-title">股市名言</h1>
    <div class="page-sub">敬畏市场，尊重趋势，克制贪念</div>

    <div v-for="g in groups" :key="g.title" class="q-group">
      <h3 class="q-title">{{ g.title }}</h3>
      <div class="q-grid">
        <div v-for="(q, i) in g.quotes" :key="i" class="q-card">
          <div class="q-text">“{{ q.text }}”</div>
          <div class="q-author">—— {{ q.author }}</div>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.q-group {
  margin-bottom: 26px;
}

.q-title {
  font-size: 14px;
  font-weight: 600;
  color: var(--text-dim);
  margin: 0 0 10px;
  padding-left: 10px;
  border-left: 3px solid var(--accent);
}

.q-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(min(300px, 100%), 1fr));
  gap: 12px;
}

.q-card {
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 14px 16px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  transition: all 0.15s;
}

.q-card:hover {
  border-color: var(--accent);
  transform: translateY(-2px);
}

.q-text {
  font-size: 14px;
  line-height: 1.6;
  color: var(--text);
}

.q-author {
  font-size: 12px;
  color: var(--text-dim);
  text-align: right;
}
</style>
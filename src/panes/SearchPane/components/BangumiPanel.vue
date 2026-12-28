<script setup lang="tsx">
import { BangumiSearchResult, commands, EpInBangumi } from '../../../bindings.ts'
import { PartialSelectionOptions, SelectionArea } from '@viselect/vue'
import { ref, nextTick, watch, computed, onUnmounted, useTemplateRef } from 'vue'
import CollectionCard from './CollectionCard.vue'
import {
  BatchAddItemResult,
  isRateLimitError,
  runBatchAdd,
  useEpisodeCard,
  useEpisodeDropdown,
  useEpisodeSelection,
} from '../../../utils.tsx'
import EpisodeCard, { EpisodeInfo } from './EpisodeCard.vue'
import { NButton, NCollapseTransition, NDropdown, NTab, NTabs, useMessage } from 'naive-ui'

const props = defineProps<{
  bangumiResult: BangumiSearchResult
}>()

const message = useMessage()
const collectionCardShowing = ref<boolean>(false)
const tabsInstRef = useTemplateRef('tabsInstRef')

const selectionOptions: PartialSelectionOptions = {
  selectables: '.selectable',
  features: { deselectOnBlur: true },
  boundaries: '.bangumi-panel-selection-container',
}
const selectionAreaRef = useTemplateRef('selectionAreaRef')
const { selectedIds, updateSelectedIds, unselectAll } = useEpisodeSelection()
const checkedIds = ref<Set<number>>(new Set())

const downloadingChecked = ref<boolean>(false)
const cancelBatchDownload = ref<boolean>(false)
const batchDownloadProgressText = ref<string>('')

onUnmounted(() => {
  cancelBatchDownload.value = true
})

const rootDivRef = useTemplateRef('rootDivRef')
const episodeCardRefs = useTemplateRef('episodeCardRefs')
const episodeCardRefsMap = computed<Map<number, InstanceType<typeof EpisodeCard>>>(() => {
  const map = new Map<number, InstanceType<typeof EpisodeCard>>()
  episodeCardRefs.value?.forEach((card) => {
    if (card !== null) {
      map.set(card.episodeInfo.aid, card)
    }
  })
  return map
})

const { dropdownX, dropdownY, dropdownShowing, dropdownOptions, showDropdown } = useEpisodeDropdown(
  () => {
    selectedIds.value.forEach((aid) => checkedIds.value.add(aid))
    dropdownShowing.value = false
  },
  () => {
    selectedIds.value.forEach((aid) => checkedIds.value.delete(aid))
    dropdownShowing.value = false
  },
  () => {
    showingEpisodes.value.forEach((ep) => selectedIds.value.add(ep.aid))
    dropdownShowing.value = false
  },
)

const { downloadEpisode, checkboxChecked, handleCheckboxClick, handleContextMenu } = useEpisodeCard(
  async (episodeInfo: EpisodeInfo) => {
    if (episodeInfo.epId !== undefined && episodeInfo.epId !== 0) {
      // 创建番剧下载任务
      await downloadBangumiEpisode(episodeInfo.epId)
      return
    } else {
      await downloadNormalEpisode(episodeInfo.aid)
    }
  },
  (episodeInfo: EpisodeInfo) => {
    return checkedIds.value.has(episodeInfo.aid)
  },
  (episodeInfo: EpisodeInfo) => {
    const checked = checkedIds.value.has(episodeInfo.aid)
    if (checked) {
      checkedIds.value.delete(episodeInfo.aid)
    } else {
      checkedIds.value.add(episodeInfo.aid)
    }
  },
  (episodeInfo: EpisodeInfo) => {
    if (selectedIds.value.has(episodeInfo.aid)) {
      return
    }
    selectedIds.value.clear()
    selectedIds.value.add(episodeInfo.aid)
    const selection = selectionAreaRef.value?.selection
    if (selection) {
      selection.clearSelection()
      selection.select(`[data-key="${episodeInfo.aid}"]`)
    }
  },
)

const currentTabIndex = ref<number>(0)

const tabNames = computed<string[]>(() => {
  const sections = props.bangumiResult.info.section
  if (sections === null) {
    return ['正片']
  }
  return ['正片', ...sections.map((section) => section.title)]
})

const showingEpisodes = computed<EpInBangumi[]>(() => {
  if (currentTabIndex.value === 0) {
    return props.bangumiResult.info.episodes
  }
  const sections = props.bangumiResult.info.section
  if (sections === null || currentTabIndex.value - 1 >= sections.length) {
    return []
  }
  return sections[currentTabIndex.value - 1].episodes
})

const currentTabCheckedIds = computed<number[]>(() => {
  const currentTabAids = new Set(showingEpisodes.value.map((ep) => ep.aid))
  return Array.from(checkedIds.value).filter((aid) => currentTabAids.has(aid))
})

watch(currentTabIndex, () => {
  selectionAreaRef.value?.$el.scrollTo({ top: 0, behavior: 'instant' })
})

watch(
  () => props.bangumiResult,
  async () => {
    cancelBatchDownload.value = true
    const episode = props.bangumiResult.ep
    if (episode === null) {
      currentTabIndex.value = 0
      selectedIds.value.clear()
      checkedIds.value.clear()
      selectionAreaRef.value?.selection?.clearSelection()
      selectionAreaRef.value?.$el.scrollTo({ top: 0, behavior: 'instant' })
      await nextTick()
      tabsInstRef.value?.syncBarPosition()
      return
    }

    const sections = props.bangumiResult.info.section
    if (sections === null || props.bangumiResult.info.episodes.some((ep) => ep.aid === episode.aid)) {
      currentTabIndex.value = 0
    } else {
      currentTabIndex.value = sections.findIndex((s) => s.episodes.some((ep) => ep.aid === episode.aid)) + 1
    }

    selectedIds.value = new Set([episode.aid])
    checkedIds.value = new Set([episode.aid])
    const selection = selectionAreaRef.value?.selection
    if (selection) {
      selection.clearSelection()
      selection.select(`[data-key="${episode.aid}"]`)
    }

    await nextTick()
    tabsInstRef.value?.syncBarPosition()

    if (rootDivRef.value === null) {
      return
    }

    const targetElement = rootDivRef.value.querySelector(`[data-key="${episode.aid}"]`)
    if (targetElement !== undefined && targetElement !== null) {
      targetElement.scrollIntoView({ behavior: 'smooth', block: 'center' })
    }
  },
  { immediate: true },
)

function stopBatchDownload() {
  cancelBatchDownload.value = true
}

async function downloadCheckedEpisodes() {
  const aids = currentTabCheckedIds.value
  if (downloadingChecked.value || aids.length === 0) {
    return
  }

  downloadingChecked.value = true
  cancelBatchDownload.value = false
  batchDownloadProgressText.value = `添加中 0/${aids.length}`

  try {
    const summary = await runBatchAdd({
      items: aids,
      worker: async (aid): Promise<BatchAddItemResult> => {
        const ep = showingEpisodes.value.find((item) => item.aid === aid)
        if (ep === undefined) {
          return { ok: false }
        }
        if (ep.link_type === null) {
          return downloadBangumiEpisode(ep.ep_id)
        }
        return downloadNormalEpisode(ep.aid)
      },
      shouldCancel: () => cancelBatchDownload.value,
      onProgress: (completed, total) => {
        batchDownloadProgressText.value = `添加中 ${completed}/${total}`
      },
      onItemSuccess: (aid) => {
        checkedIds.value.delete(aid)
        playCardDownloadAnimation(aid)
      },
      concurrency: 2,
      delayMs: 80,
      maxConsecutiveRateLimits: 2,
    })

    if (summary.rateLimited) {
      message.error(
        `触发 B 站风控限制（412），已自动暂停批量添加（成功 ${summary.successCount} 个，失败 ${summary.failCount} 个），请稍等 1–2 分钟或检查代理设置后重试`,
      )
    } else if (summary.canceled) {
      message.warning(`已停止添加：成功 ${summary.successCount} 个，失败 ${summary.failCount} 个`)
    } else if (summary.failCount > 0) {
      message.warning(`批量添加完成：成功 ${summary.successCount} 个，失败 ${summary.failCount} 个`)
    } else {
      message.success(`已添加 ${summary.successCount} 个视频到下载队列`)
    }
  } finally {
    downloadingChecked.value = false
    cancelBatchDownload.value = false
    batchDownloadProgressText.value = ''
  }
}

async function downloadBangumiEpisode(epId: number): Promise<BatchAddItemResult> {
  await commands.createDownloadTasks({ Bangumi: { ep_ids: [epId], info: props.bangumiResult.info } })
  return { ok: true }
}

async function downloadNormalEpisode(aid: number): Promise<BatchAddItemResult> {
  // 获取普通视频信息，用于创建下载任务
  const getNormalInfoResult = await commands.getNormalInfo({ Aid: aid })
  if (getNormalInfoResult.status === 'error') {
    console.error(getNormalInfoResult.error)
    return { ok: false, rateLimited: isRateLimitError(getNormalInfoResult.error) }
  }
  // 创建下载任务
  await commands.createDownloadTasks({ Normal: { info: getNormalInfoResult.data, aid_cid_pairs: [[aid, null]] } })
  return { ok: true }
}

function playCardDownloadAnimation(aid: number) {
  const card = episodeCardRefsMap.value.get(aid)
  if (card !== undefined) {
    card.playDownloadAnimation()
  }
}
</script>

<template>
  <div class="flex flex-col h-full select-none" ref="rootDivRef">
    <SelectionArea ref="selectionAreaRef" :options="selectionOptions" @move="updateSelectedIds" @start="unselectAll" />
    <div
      class="bangumi-panel-selection-container flex flex-col flex-1 px-2 pt-0 overflow-auto"
      @contextmenu="showDropdown">
      <div class="animate-pulse text-violet">左键拖动进行框选，右键打开菜单，滚轮可以滚动底部的标签</div>
      <div class="flex flex-wrap gap-2">
        <EpisodeCard
          ref="episodeCardRefs"
          v-for="ep in showingEpisodes"
          :key="ep.aid"
          :data-key="ep.aid"
          :class="['selectable', selectedIds.has(ep.aid) ? 'selected shadow-md' : 'hover:bg-gray-1']"
          :search-result="bangumiResult"
          :episode="ep"
          :episode-type="'Bangumi'"
          :download-episode="downloadEpisode"
          :checkbox-checked="checkboxChecked"
          :handle-checkbox-click="handleCheckboxClick"
          :handle-context-menu="handleContextMenu" />
      </div>
    </div>

    <n-tabs
      ref="tabsInstRef"
      class="select-none mt-2"
      v-model:value="currentTabIndex"
      type="line"
      size="small"
      placement="bottom">
      <n-tab v-for="(tabName, index) in tabNames" :key="index" :name="index" :tab="tabName" />

      <template #suffix>
        <div class="flex items-center gap-2 ml-auto mr-2 mb-2">
          <n-button size="small" @click="collectionCardShowing = !collectionCardShowing">
            {{ collectionCardShowing ? '隐藏合集' : '显示合集' }}
          </n-button>
          <n-button v-if="downloadingChecked" size="small" type="warning" @click="stopBatchDownload">停止添加</n-button>
          <n-button
            size="small"
            type="primary"
            :disabled="currentTabCheckedIds.length === 0 || downloadingChecked"
            :loading="downloadingChecked"
            @click="downloadCheckedEpisodes">
            {{
              downloadingChecked
                ? batchDownloadProgressText
                : `下载勾选视频${currentTabCheckedIds.length > 0 ? `(${currentTabCheckedIds.length})` : ''}`
            }}
          </n-button>
        </div>
      </template>
    </n-tabs>

    <n-collapse-transition :show="collectionCardShowing">
      <CollectionCard
        class="mt-0"
        :title="bangumiResult.info.title"
        :description="bangumiResult.info.evaluate"
        :cover="bangumiResult.info.cover"
        :up-name="bangumiResult.info.up_info?.uname"
        :up-avatar="bangumiResult.info.up_info?.avatar"
        :up-uid="bangumiResult.info.up_info?.mid" />
    </n-collapse-transition>

    <n-dropdown
      placement="bottom-start"
      trigger="manual"
      :x="dropdownX"
      :y="dropdownY"
      :options="dropdownOptions"
      :show="dropdownShowing"
      :on-clickoutside="() => (dropdownShowing = false)" />
  </div>
</template>

<style scoped>
.bangumi-panel-selection-container .selected {
  @apply bg-[rgb(204,232,255)];
}

:deep(.n-tabs-nav__suffix) {
  @apply important-border-0;
}
</style>

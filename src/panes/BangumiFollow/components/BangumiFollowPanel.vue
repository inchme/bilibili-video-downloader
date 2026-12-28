<script setup lang="ts">
import { BangumiFollowInfo, commands, EpInBangumiFollow } from '../../../bindings.ts'
import { computed, onUnmounted, ref, useTemplateRef, watch } from 'vue'
import { useStore } from '../../../store.ts'
import BangumiFollowCard from './BangumiFollowCard.vue'
import {
  BatchAddItemResult,
  isRateLimitError,
  runBatchAdd,
  useEpisodeDropdown,
  useEpisodeSelection,
} from '../../../utils.tsx'
import { PartialSelectionOptions, SelectionArea } from '@viselect/vue'
import { NButton, NDropdown, NPagination, NSelect, SelectOption, useMessage } from 'naive-ui'

const store = useStore()
const message = useMessage()

const bangumiFollowInfo = defineModel<BangumiFollowInfo>('bangumiFollowInfo', { required: true })

const selectedType = ref<number>(1)
const selectTypeOptions: SelectOption[] = [
  { label: '追番', value: 1 },
  { label: '追剧', value: 2 },
]

const selectedFollowStatus = ref<number>(0)
const selectFollowStatusOptions: SelectOption[] = [
  { label: '全部', value: 0 },
  { label: '想看', value: 1 },
  { label: '在看', value: 2 },
  { label: '看过', value: 3 },
]

let lastType = selectedType.value
let lastFollowStatus = selectedFollowStatus.value

const currentPage = ref<number>(1)
const pageCount = computed<number>(() => {
  if (bangumiFollowInfo.value === undefined) {
    return 1
  }
  return Math.max(1, Math.ceil(bangumiFollowInfo.value.total / 24))
})

const currentPageIds = computed<number[]>(() => {
  return (bangumiFollowInfo.value.list ?? []).map((ep) => ep.season_id)
})

const bangumiFollowCardRefs = useTemplateRef('bangumiFollowCardRefs')
const bangumiFollowCardRefsMap = computed<Map<number, InstanceType<typeof BangumiFollowCard>>>(() => {
  const map = new Map<number, InstanceType<typeof BangumiFollowCard>>()
  bangumiFollowCardRefs.value?.forEach((card) => {
    if (card !== null) {
      map.set(card.ep.season_id, card)
    }
  })
  return map
})

const selectionOptions: PartialSelectionOptions = {
  selectables: '.selectable',
  features: { deselectOnBlur: true },
  boundaries: '.bangumi-follow-panel-selection-container',
}
const selectionAreaRef = useTemplateRef('selectionAreaRef')
const { selectedIds, updateSelectedIds, unselectAll } = useEpisodeSelection()
const checkedIds = ref<Set<number>>(new Set())

const allCurrentPageChecked = computed<boolean>(() => {
  return currentPageIds.value.length > 0 && currentPageIds.value.every((id) => checkedIds.value.has(id))
})
const checkedCount = computed<number>(() => checkedIds.value.size)

const downloadingChecked = ref<boolean>(false)
const cancelBatchDownload = ref<boolean>(false)
const batchDownloadProgressText = ref<string>('')

onUnmounted(() => {
  cancelBatchDownload.value = true
})

watch(bangumiFollowInfo, () => {
  selectedIds.value.clear()
  selectionAreaRef.value?.selection?.clearSelection()
  selectionAreaRef.value?.$el.scrollTo({ top: 0, behavior: 'instant' })
})

const { dropdownX, dropdownY, dropdownShowing, dropdownOptions, showDropdown } = useEpisodeDropdown(
  () => {
    selectedIds.value.forEach((seasonId) => checkedIds.value.add(seasonId))
    dropdownShowing.value = false
  },
  () => {
    selectedIds.value.forEach((seasonId) => checkedIds.value.delete(seasonId))
    dropdownShowing.value = false
  },
  () => {
    currentPageIds.value.forEach((seasonId) => selectedIds.value.add(seasonId))
    dropdownShowing.value = false
  },
)

const { downloadEpisode, checkboxChecked, handleCheckboxClick, handleContextMenu } = useBangumiFollowCard(
  async (ep: EpInBangumiFollow) => {
    await downloadSeason(ep.season_id)
  },
  (ep: EpInBangumiFollow) => {
    return checkedIds.value.has(ep.season_id)
  },
  (ep: EpInBangumiFollow) => {
    const checked = checkedIds.value.has(ep.season_id)
    if (checked) {
      checkedIds.value.delete(ep.season_id)
    } else {
      checkedIds.value.add(ep.season_id)
    }
  },
  (ep: EpInBangumiFollow) => {
    if (selectedIds.value.has(ep.season_id)) {
      return
    }

    selectedIds.value.clear()
    selectedIds.value.add(ep.season_id)
    const selection = selectionAreaRef.value?.selection
    if (selection) {
      selection.clearSelection()
      selection.select(`[data-key="${ep.season_id}"]`)
    }
  },
)

function toggleSelectCurrentPage() {
  if (currentPageIds.value.length === 0) {
    return
  }
  if (allCurrentPageChecked.value) {
    currentPageIds.value.forEach((id) => checkedIds.value.delete(id))
  } else {
    currentPageIds.value.forEach((id) => checkedIds.value.add(id))
  }
}

function clearCheckedIds() {
  checkedIds.value.clear()
}

async function getBangumiFollowInfo(page: number) {
  if (store.userInfo === undefined) {
    return
  }

  const prevPage = currentPage.value
  const targetType = selectedType.value
  const targetFollowStatus = selectedFollowStatus.value
  currentPage.value = page

  const result = await commands.getBangumiFollowInfo({
    vmid: store.userInfo.mid,
    pn: page,
    type: targetType,
    follow_status: targetFollowStatus,
  })
  if (result.status === 'error') {
    console.error(result.error)
    currentPage.value = prevPage
    selectedType.value = lastType
    selectedFollowStatus.value = lastFollowStatus
    message.error('获取追番列表失败，请稍后重试')
    return
  }

  if (targetType !== lastType || targetFollowStatus !== lastFollowStatus) {
    lastType = targetType
    lastFollowStatus = targetFollowStatus
    checkedIds.value.clear()
    cancelBatchDownload.value = true
  }

  bangumiFollowInfo.value = result.data
}

async function downloadSeason(seasonId: number): Promise<BatchAddItemResult> {
  // 获取番剧信息，用于创建下载任务
  const result = await commands.getBangumiInfo({ SeasonId: seasonId })
  if (result.status === 'error') {
    console.error(result.error)
    return { ok: false, rateLimited: isRateLimitError(result.error) }
  }
  const info = result.data
  // 创建下载任务
  await commands.createDownloadTasks({
    Bangumi: { info, ep_ids: info.episodes.map((ep) => ep.ep_id) },
  })
  return { ok: true }
}

function stopBatchDownload() {
  cancelBatchDownload.value = true
}

async function downloadCheckedEpisodes() {
  if (downloadingChecked.value || checkedIds.value.size === 0) {
    return
  }

  const seasonIds = Array.from(checkedIds.value)
  downloadingChecked.value = true
  cancelBatchDownload.value = false
  batchDownloadProgressText.value = `添加中 0/${seasonIds.length}`

  try {
    const summary = await runBatchAdd({
      items: seasonIds,
      worker: downloadSeason,
      shouldCancel: () => cancelBatchDownload.value,
      onProgress: (completed, total) => {
        batchDownloadProgressText.value = `添加中 ${completed}/${total}`
      },
      onItemSuccess: (seasonId) => {
        checkedIds.value.delete(seasonId)
        const card = bangumiFollowCardRefsMap.value.get(seasonId)
        if (card !== undefined) {
          card.playDownloadAnimation()
        }
      },
      concurrency: 2,
      delayMs: 80,
      maxConsecutiveRateLimits: 2,
    })

    if (summary.rateLimited) {
      message.error(
        `触发 B 站风控限制（412），已自动暂停批量添加（成功 ${summary.successCount} 部，失败 ${summary.failCount} 部），请稍等 1–2 分钟或检查代理设置后重试`,
      )
    } else if (summary.canceled) {
      message.warning(`已停止添加：成功 ${summary.successCount} 部，失败 ${summary.failCount} 部`)
    } else if (summary.failCount > 0) {
      message.warning(`批量添加完成：成功 ${summary.successCount} 部，失败 ${summary.failCount} 部`)
    } else {
      message.success(`已添加 ${summary.successCount} 部剧集到下载队列`)
    }
  } finally {
    downloadingChecked.value = false
    cancelBatchDownload.value = false
    batchDownloadProgressText.value = ''
  }
}

function useBangumiFollowCard(
  downloadEpisode: (ep: EpInBangumiFollow) => Promise<void>,
  checkboxChecked: (ep: EpInBangumiFollow) => boolean,
  handleCheckboxClick: (ep: EpInBangumiFollow) => void,
  handleContextMenu: (ep: EpInBangumiFollow) => void,
) {
  return {
    downloadEpisode,
    checkboxChecked,
    handleCheckboxClick,
    handleContextMenu,
  }
}
</script>

<template>
  <div class="flex flex-col h-full select-none overflow-auto">
    <SelectionArea ref="selectionAreaRef" :options="selectionOptions" @move="updateSelectedIds" @start="unselectAll" />
    <div
      class="bangumi-follow-panel-selection-container flex flex-col flex-1 px-2 overflow-auto"
      @contextmenu="showDropdown">
      <div class="animate-pulse text-violet">左键拖动进行框选，右键打开菜单</div>
      <div class="flex flex-wrap gap-2">
        <BangumiFollowCard
          v-for="ep in bangumiFollowInfo.list"
          :key="ep.season_id"
          ref="bangumiFollowCardRefs"
          :data-key="ep.season_id"
          :class="[
            'selectable border border-solid border-transparent',
            selectedIds.has(ep.season_id) ? 'selected shadow-md' : 'hover:bg-gray-1',
          ]"
          :ep="ep"
          :download-episode="downloadEpisode"
          :checkbox-checked="checkboxChecked"
          :handle-checkbox-click="handleCheckboxClick"
          :handle-context-menu="handleContextMenu" />
      </div>
    </div>
    <div class="flex flex-wrap items-center gap-2 m-2 box-border">
      <n-pagination :page-count="pageCount" :page="currentPage" @update:page="getBangumiFollowInfo($event)" />
      <n-select
        class="w-20"
        v-model:value="selectedType"
        :options="selectTypeOptions"
        size="small"
        @update:value="getBangumiFollowInfo(1)" />
      <n-select
        class="w-20"
        v-model:value="selectedFollowStatus"
        :options="selectFollowStatusOptions"
        size="small"
        @update:value="getBangumiFollowInfo(1)" />
      <div class="ml-auto flex flex-wrap items-center gap-2">
        <n-button size="small" :disabled="currentPageIds.length === 0" @click="toggleSelectCurrentPage">
          {{ allCurrentPageChecked ? '取消本页' : '全选本页' }}
        </n-button>
        <n-button v-if="checkedCount > 0" size="small" :disabled="downloadingChecked" @click="clearCheckedIds">
          清空({{ checkedCount }})
        </n-button>
        <n-button v-if="downloadingChecked" size="small" type="warning" @click="stopBatchDownload">停止添加</n-button>
        <n-button
          size="small"
          type="primary"
          :disabled="checkedCount === 0 || downloadingChecked"
          :loading="downloadingChecked"
          @click="downloadCheckedEpisodes">
          {{
            downloadingChecked
              ? batchDownloadProgressText
              : `下载勾选剧集${checkedCount > 0 ? `(${checkedCount})` : ''}`
          }}
        </n-button>
      </div>
    </div>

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
.bangumi-follow-panel-selection-container .selected {
  @apply bg-[rgb(204,232,255)];
}
</style>

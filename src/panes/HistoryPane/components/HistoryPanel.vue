<script setup lang="ts">
import { commands, DeviceType, HistoryDetail, HistoryInfo } from '../../../bindings.ts'
import { computed, inject, onUnmounted, ref, useTemplateRef, watch } from 'vue'
import { searchPaneRefKey } from '../../../injection_keys.ts'
import HistoryCard from './HistoryCard.vue'
import {
  BatchAddItemResult,
  isRateLimitError,
  runBatchAdd,
  useEpisodeDropdown,
  useEpisodeSelection,
} from '../../../utils.tsx'
import { PartialSelectionOptions, SelectionArea } from '@viselect/vue'
import FloatLabelInput from '../../../components/FloatLabelInput.vue'
import { PhMagnifyingGlass } from '@phosphor-icons/vue'
import {
  NButton,
  NDatePicker,
  NDropdown,
  NIcon,
  NInputGroup,
  NPagination,
  NPopover,
  NSelect,
  NTab,
  NTabs,
  useMessage,
} from 'naive-ui'

const historyInfo = defineModel<HistoryInfo>('historyInfo', { required: true })

const message = useMessage()
const searchPaneRef = inject(searchPaneRefKey)

const currentPage = ref<number>(1)
const pageCount = computed<number>(() => Math.max(1, Math.ceil(historyInfo.value.page.total / 20)))

const currentPageDownloadableIds = computed<number[]>(() => {
  return (historyInfo.value.list ?? []).filter((detail) => detail.badge === '').map((detail) => detail.kid)
})

const searching = ref<boolean>(false)

const searchInput = ref<string>('')

type DurationTabName = 'all' | '<10' | '10-30' | '30-60' | '>60'
const durationTabName = ref<DurationTabName>('all')
let addTimeStart: number = 0
let addTimeEnd: number = 0

const datePickerRange = ref<[number, number]>(getInitRange())
type StartTimeTabName = 'all' | 'today' | 'yesterday' | 'week' | 'date-picker'
const startTimeTabName = ref<StartTimeTabName>('all')
let arcMinDuration: number = 0
let arcMaxDuration: number = 0

const selectedDeviceType = ref<DeviceType>('All')

const downloadingChecked = ref<boolean>(false)
const cancelBatchDownload = ref<boolean>(false)
const batchDownloadProgressText = ref<string>('')

onUnmounted(() => {
  cancelBatchDownload.value = true
})

watch(durationTabName, () => {
  if (durationTabName.value === 'all') {
    arcMinDuration = 0
    arcMaxDuration = 0
  } else if (durationTabName.value === '<10') {
    arcMinDuration = 0
    arcMaxDuration = 10 * 60
  } else if (durationTabName.value === '10-30') {
    arcMinDuration = 10 * 60
    arcMaxDuration = 30 * 60
  } else if (durationTabName.value === '30-60') {
    arcMinDuration = 30 * 60
    arcMaxDuration = 60 * 60
  } else if (durationTabName.value === '>60') {
    arcMinDuration = 60 * 60
    arcMaxDuration = 0
  }

  getHistory(1)
})

watch(startTimeTabName, () => {
  const tabName = startTimeTabName.value
  if (tabName === 'date-picker') {
    return
  }

  if (tabName === 'all') {
    addTimeStart = 0
    addTimeEnd = 0
  } else if (tabName === 'today') {
    const now = new Date()
    addTimeStart = Math.floor(new Date(now.setHours(0, 0, 0, 0)).getTime() / 1000)
    addTimeEnd = 0
  } else if (tabName === 'yesterday') {
    const now = new Date()
    const yesterday = new Date(now.setDate(now.getDate() - 1))
    addTimeStart = Math.floor(new Date(yesterday.setHours(0, 0, 0, 0)).getTime() / 1000)
    addTimeEnd = Math.floor(new Date(yesterday.setHours(23, 59, 59, 0)).getTime() / 1000)
  } else if (tabName === 'week') {
    const now = new Date()
    const weekAgo = new Date(now.setDate(now.getDate() - 7))
    addTimeStart = Math.floor(new Date(weekAgo.setHours(0, 0, 0, 0)).getTime() / 1000)
    addTimeEnd = 0
  }

  getHistory(1)
})

watch(selectedDeviceType, () => getHistory(1))

async function getHistory(page: number) {
  const prevPage = currentPage.value
  currentPage.value = page
  searching.value = true

  try {
    const result = await commands.getHistoryInfo({
      pn: page,
      keyword: searchInput.value,
      add_time_start: addTimeStart,
      add_time_end: addTimeEnd,
      arc_min_duration: arcMinDuration,
      arc_max_duration: arcMaxDuration,
      device_type: selectedDeviceType.value,
    })
    if (result.status === 'error') {
      console.error(result.error)
      currentPage.value = prevPage
      message.error('获取历史记录失败，请稍后重试')
      return
    }
    historyInfo.value = result.data
  } finally {
    searching.value = false
  }
}

const historyCardRefs = useTemplateRef<InstanceType<typeof HistoryCard>[]>('historyCardRefs')
const historyCardRefsMap = computed<Map<number, InstanceType<typeof HistoryCard>>>(() => {
  const map = new Map<number, InstanceType<typeof HistoryCard>>()
  historyCardRefs.value?.forEach((card) => {
    if (card !== null) {
      map.set(card.historyDetail.kid, card)
    }
  })
  return map
})

const selectionOptions: PartialSelectionOptions = {
  selectables: '.selectable',
  features: { deselectOnBlur: true },
  boundaries: '.history-panel-selection-container',
}
const selectionAreaRef = useTemplateRef('selectionAreaRef')
const { selectedIds, updateSelectedIds, unselectAll } = useEpisodeSelection()
const checkedIds = ref<Set<number>>(new Set())

const allCurrentPageChecked = computed<boolean>(() => {
  return (
    currentPageDownloadableIds.value.length > 0 &&
    currentPageDownloadableIds.value.every((id) => checkedIds.value.has(id))
  )
})
const checkedCount = computed<number>(() => checkedIds.value.size)

watch(historyInfo, () => {
  selectedIds.value.clear()
  selectionAreaRef.value?.selection?.clearSelection()
  selectionAreaRef.value?.$el.scrollTo({ top: 0, behavior: 'instant' })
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
    currentPageDownloadableIds.value.forEach((aid) => selectedIds.value.add(aid))
    dropdownShowing.value = false
  },
)

const { downloadEpisode, checkboxChecked, handleCheckboxClick, handleContextMenu } = useFavCard(
  async (historyDetail: HistoryDetail) => {
    await downloadNormalEpisode(historyDetail.kid)
  },
  (historyDetail: HistoryDetail) => {
    return checkedIds.value.has(historyDetail.kid)
  },
  (historyDetail: HistoryDetail) => {
    const checked = checkedIds.value.has(historyDetail.kid)
    if (checked) {
      checkedIds.value.delete(historyDetail.kid)
    } else {
      checkedIds.value.add(historyDetail.kid)
    }
  },
  (historyDetail: HistoryDetail) => {
    if (selectedIds.value.has(historyDetail.kid)) {
      return
    }

    selectedIds.value.clear()
    selectedIds.value.add(historyDetail.kid)
    const selection = selectionAreaRef.value?.selection
    if (selection) {
      selection.clearSelection()
      selection.select(`[data-key="${historyDetail.kid}"]`)
    }
  },
)

function toggleSelectCurrentPage() {
  if (currentPageDownloadableIds.value.length === 0) {
    return
  }
  if (allCurrentPageChecked.value) {
    currentPageDownloadableIds.value.forEach((id) => checkedIds.value.delete(id))
  } else {
    currentPageDownloadableIds.value.forEach((id) => checkedIds.value.add(id))
  }
}

function clearCheckedIds() {
  checkedIds.value.clear()
}

async function downloadNormalEpisode(aid: number): Promise<BatchAddItemResult> {
  // 获取普通视频信息，用于创建下载任务
  const result = await commands.getNormalInfo({ Aid: aid })
  if (result.status === 'error') {
    console.error(result.error)
    return { ok: false, rateLimited: isRateLimitError(result.error) }
  }
  // 创建下载任务
  await commands.createDownloadTasks({ Normal: { info: result.data, aid_cid_pairs: [[aid, null]] } })
  return { ok: true }
}

function stopBatchDownload() {
  cancelBatchDownload.value = true
}

async function downloadCheckedEpisodes() {
  if (downloadingChecked.value || checkedIds.value.size === 0) {
    return
  }

  const aids = Array.from(checkedIds.value)
  downloadingChecked.value = true
  cancelBatchDownload.value = false
  batchDownloadProgressText.value = `添加中 0/${aids.length}`

  try {
    const summary = await runBatchAdd({
      items: aids,
      worker: downloadNormalEpisode,
      shouldCancel: () => cancelBatchDownload.value,
      onProgress: (completed, total) => {
        batchDownloadProgressText.value = `添加中 ${completed}/${total}`
      },
      onItemSuccess: (aid) => {
        checkedIds.value.delete(aid)
        const card = historyCardRefsMap.value.get(aid)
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

function handleTimePickerConfirm(range: [number, number] | null) {
  if (range === null) {
    return
  }

  addTimeStart = Math.floor(new Date(range[0]).setHours(0, 0, 0, 0) / 1000)
  addTimeEnd = Math.floor(new Date(range[1]).setHours(23, 59, 59, 0) / 1000)

  startTimeTabName.value = 'date-picker'
  getHistory(1)
}

function getInitRange(): [number, number] {
  const now = new Date()

  const lastMonthStart = new Date(now.getFullYear(), now.getMonth() - 1, 1)
  lastMonthStart.setHours(0, 0, 0, 0)

  const todayEnd = new Date(now)
  todayEnd.setHours(23, 59, 59, 999)

  return [lastMonthStart.getTime(), todayEnd.getTime()]
}

function useFavCard(
  downloadEpisode: (historyDetail: HistoryDetail) => Promise<void>,
  checkboxChecked: (historyDetail: HistoryDetail) => boolean,
  handleCheckboxClick: (historyDetail: HistoryDetail) => void,
  handleContextMenu: (historyDetail: HistoryDetail) => void,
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
    <n-input-group class="box-border px-2 pt-2">
      <FloatLabelInput
        label="搜索标题/up主昵称"
        size="small"
        v-model:value="searchInput"
        clearable
        @keydown.enter="getHistory(1)" />
      <n-popover trigger="click" :show-arrow="false">
        <template #trigger>
          <n-select class="w-20%" :show="false" default-value="更多筛选" size="small" />
        </template>
        <div class="w-155">
          <n-tabs class="w-111.5" type="segment" size="small" v-model:value="durationTabName">
            <n-tab name="all">全部时长</n-tab>
            <n-tab name="<10">10分钟以下</n-tab>
            <n-tab name="10-30">10-30分钟</n-tab>
            <n-tab name="30-60">30-60分钟</n-tab>
            <n-tab name=">60">60分钟以上</n-tab>
          </n-tabs>
          <div class="flex items-center">
            <n-tabs
              class="justify-between"
              type="segment"
              size="small"
              v-model:value="startTimeTabName"
              @before-leave="(tabName: StartTimeTabName) => tabName !== 'date-picker'">
              <n-tab name="all">全部时间</n-tab>
              <n-tab name="today">今天</n-tab>
              <n-tab name="yesterday">昨天</n-tab>
              <n-tab name="week">近一周</n-tab>
              <n-tab class="cursor-default!" name="date-picker">
                <n-date-picker
                  size="small"
                  class="ml-auto w-63.5 px-1"
                  v-model:value="datePickerRange"
                  type="daterange"
                  @confirm="handleTimePickerConfirm" />
              </n-tab>
            </n-tabs>
          </div>
          <n-tabs class="w-111.5" type="segment" size="small" v-model:value="selectedDeviceType">
            <n-tab name="All">全部设备</n-tab>
            <n-tab name="PC">PC</n-tab>
            <n-tab name="Mobile">手机</n-tab>
            <n-tab name="TV">TV</n-tab>
            <n-tab name="Pad">平板</n-tab>
          </n-tabs>
        </div>
      </n-popover>
      <n-button :loading="searching" type="primary" size="small" class="w-10%" @click="getHistory(1)">
        <template #icon>
          <n-icon size="22">
            <PhMagnifyingGlass weight="bold" />
          </n-icon>
        </template>
      </n-button>
    </n-input-group>

    <SelectionArea ref="selectionAreaRef" :options="selectionOptions" @move="updateSelectedIds" @start="unselectAll" />
    <div class="history-panel-selection-container flex flex-col flex-1 px-2 overflow-auto" @contextmenu="showDropdown">
      <div class="animate-pulse text-violet">左键拖动进行框选，右键打开菜单</div>
      <div class="flex flex-wrap gap-2">
        <template v-for="historyDetail in historyInfo.list" :key="historyDetail.kid">
          <HistoryCard
            v-if="historyDetail.badge === ''"
            ref="historyCardRefs"
            :data-key="historyDetail.kid"
            :class="[
              'selectable border border-solid border-transparent',
              selectedIds.has(historyDetail.kid) ? 'selected shadow-md' : 'hover:bg-gray-1',
            ]"
            episode-type="Normal"
            :history-detail="historyDetail"
            :download-episode="downloadEpisode"
            :checkbox-checked="checkboxChecked"
            :handle-checkbox-click="handleCheckboxClick"
            :handle-context-menu="handleContextMenu"
            :search="searchPaneRef?.search" />

          <HistoryCard
            v-else-if="historyDetail.badge === '课堂'"
            ref="historyCardRefs"
            class="border border-solid border-transparent hover:border-gray-3"
            episode-type="Cheese"
            :history-detail="historyDetail"
            :search="searchPaneRef?.search" />

          <HistoryCard
            v-else
            ref="historyCardRefs"
            class="border border-solid border-transparent hover:border-gray-3"
            episode-type="Bangumi"
            :history-detail="historyDetail"
            :search="searchPaneRef?.search" />
        </template>
      </div>
    </div>

    <div class="flex flex-wrap items-center gap-2 m-2 box-border">
      <n-pagination :page-count="pageCount" :page="currentPage" @update:page="getHistory($event)" />
      <div class="ml-auto flex flex-wrap items-center gap-2">
        <n-button size="small" :disabled="currentPageDownloadableIds.length === 0" @click="toggleSelectCurrentPage">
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
              : `下载勾选视频${checkedCount > 0 ? `(${checkedCount})` : ''}`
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
.history-panel-selection-container .selected {
  @apply bg-[rgb(204,232,255)];
}
</style>

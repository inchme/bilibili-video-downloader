<script setup lang="ts">
import { commands, MediaInWatchLater, WatchLaterInfo } from '../../../bindings.ts'
import { computed, inject, onUnmounted, ref, useTemplateRef, watch } from 'vue'
import {
  BatchAddItemResult,
  isRateLimitError,
  runBatchAdd,
  useEpisodeDropdown,
  useEpisodeSelection,
} from '../../../utils.tsx'
import { PartialSelectionOptions, SelectionArea } from '@viselect/vue'
import { searchPaneRefKey } from '../../../injection_keys.ts'
import WatchLaterCard from './WatchLaterCard.vue'
import { NButton, NDropdown, NPagination, useMessage } from 'naive-ui'

const watchLaterInfo = defineModel<WatchLaterInfo>('watchLaterInfo', { required: true })

const message = useMessage()
const searchPaneRef = inject(searchPaneRefKey)

const currentPage = ref<number>(1)

const pageCount = computed<number>(() => {
  if (watchLaterInfo.value === undefined) {
    return 1
  }
  return Math.max(1, Math.ceil(watchLaterInfo.value.count / 20))
})

const currentPageDownloadableIds = computed<number[]>(() => {
  return (watchLaterInfo.value.list ?? []).filter((media) => media.redirect_url === null).map((media) => media.aid)
})

const watchLaterCardRefs = useTemplateRef<InstanceType<typeof WatchLaterCard>[]>('watchLaterCardRefs')
const watchLaterCardRefsMap = computed<Map<number, InstanceType<typeof WatchLaterCard>>>(() => {
  const map = new Map<number, InstanceType<typeof WatchLaterCard>>()
  watchLaterCardRefs.value?.forEach((card) => {
    if (card !== null) {
      map.set(card.media.aid, card)
    }
  })
  return map
})

const selectionOptions: PartialSelectionOptions = {
  selectables: '.selectable',
  features: { deselectOnBlur: true },
  boundaries: '.watch-later-panel-selection-container',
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

const selectingAll = ref<boolean>(false)
const selectAllProgressText = ref<string>('全选全部')
let fetchToken = 0
let allCache: { count: number; ids: number[]; skipped: number } | undefined

const downloadingChecked = ref<boolean>(false)
const cancelBatchDownload = ref<boolean>(false)
const batchDownloadProgressText = ref<string>('')

onUnmounted(() => {
  fetchToken += 1
  cancelBatchDownload.value = true
})

watch(watchLaterInfo, () => {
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

const { downloadEpisode, checkboxChecked, handleCheckboxClick, handleContextMenu } = useWatchLaterCard(
  async (media: MediaInWatchLater) => {
    await downloadNormalEpisode(media.aid)
  },
  (media: MediaInWatchLater) => {
    return checkedIds.value.has(media.aid)
  },
  (media: MediaInWatchLater) => {
    const checked = checkedIds.value.has(media.aid)
    if (checked) {
      checkedIds.value.delete(media.aid)
    } else {
      checkedIds.value.add(media.aid)
    }
  },
  (media: MediaInWatchLater) => {
    if (selectedIds.value.has(media.aid)) {
      return
    }

    selectedIds.value.clear()
    selectedIds.value.add(media.aid)
    const selection = selectionAreaRef.value?.selection
    if (selection) {
      selection.clearSelection()
      selection.select(`[data-key="${media.aid}"]`)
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

function applyAllSelection(ids: number[], skipped: number) {
  ids.forEach((id) => checkedIds.value.add(id))
  if (skipped > 0) {
    message.success(`已全选稍后再看共 ${ids.length} 个可下载视频（已跳过 ${skipped} 个不支持的条目）`)
  } else {
    message.success(`已全选稍后再看共 ${ids.length} 个可下载视频`)
  }
}

async function selectAllInWatchLater() {
  if (selectingAll.value || downloadingChecked.value) {
    return
  }

  const currentCount = watchLaterInfo.value.count
  if (allCache !== undefined && allCache.count === currentCount) {
    applyAllSelection(allCache.ids, allCache.skipped)
    return
  }

  const MAX_PAGES = 100
  let totalPages = Math.min(MAX_PAGES, pageCount.value)
  const token = ++fetchToken
  selectingAll.value = true
  selectAllProgressText.value = `加载 0/${totalPages} 页`

  const idSet = new Set<number>()
  let skipped = 0
  let completed = true

  try {
    for (let page = 1; page <= totalPages && page <= MAX_PAGES; page += 1) {
      if (token !== fetchToken) {
        return
      }

      let pageData: WatchLaterInfo
      if (page === currentPage.value) {
        pageData = watchLaterInfo.value
      } else {
        const result = await commands.getWatchLaterInfo(page)
        if (token !== fetchToken) {
          return
        }
        if (result.status === 'error') {
          console.error(result.error)
          message.error(`拉取第 ${page} 页失败，已保留已加载的 ${idSet.size} 个视频`)
          completed = false
          break
        }
        pageData = result.data
      }

      const dynamicPages = Math.min(MAX_PAGES, Math.max(1, Math.ceil(pageData.count / 20)))
      totalPages = Math.max(totalPages, dynamicPages)

      const list = pageData.list ?? []
      for (const media of list) {
        if (media.redirect_url === null) {
          idSet.add(media.aid)
        } else {
          skipped += 1
        }
      }

      selectAllProgressText.value = `加载 ${page}/${totalPages} 页`
      if (list.length === 0) {
        break
      }
      if (page < totalPages && page < MAX_PAGES) {
        await new Promise((resolve) => setTimeout(resolve, 150))
      }
    }

    if (token !== fetchToken) {
      return
    }

    const ids = Array.from(idSet)
    if (completed) {
      allCache = { count: currentCount, ids, skipped }
    }
    applyAllSelection(ids, skipped)
  } finally {
    if (token === fetchToken) {
      selectingAll.value = false
      selectAllProgressText.value = '全选全部'
    }
  }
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
        const card = watchLaterCardRefsMap.value.get(aid)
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

async function getWatchLaterInfo(page: number) {
  const prevPage = currentPage.value
  currentPage.value = page
  const result = await commands.getWatchLaterInfo(page)
  if (result.status === 'error') {
    console.error(result.error)
    currentPage.value = prevPage
    message.error('获取稍后再看列表失败，请稍后重试')
    return
  }
  watchLaterInfo.value = result.data
}

function useWatchLaterCard(
  downloadEpisode: (media: MediaInWatchLater) => Promise<void>,
  checkboxChecked: (media: MediaInWatchLater) => boolean,
  handleCheckboxClick: (media: MediaInWatchLater) => void,
  handleContextMenu: (media: MediaInWatchLater) => void,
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
      class="watch-later-panel-selection-container flex flex-col flex-1 px-2 overflow-auto"
      @contextmenu="showDropdown">
      <div class="animate-pulse text-violet">左键拖动进行框选，右键打开菜单</div>
      <div class="flex flex-wrap gap-2">
        <template v-for="media in watchLaterInfo.list" :key="media.aid">
          <WatchLaterCard
            v-if="media.redirect_url === null"
            ref="watchLaterCardRefs"
            :data-key="media.aid"
            :class="[
              'selectable border border-solid border-transparent',
              selectedIds.has(media.aid) ? 'selected shadow-md' : 'hover:bg-gray-1',
            ]"
            :media="media"
            :download-episode="downloadEpisode"
            :checkbox-checked="checkboxChecked"
            :handle-checkbox-click="handleCheckboxClick"
            :handle-context-menu="handleContextMenu"
            :search="searchPaneRef?.search" />
          <WatchLaterCard
            v-else
            class="border border-solid border-transparent hover:border-gray-3"
            :media="media"
            :search="searchPaneRef?.search" />
        </template>
      </div>
    </div>

    <div class="flex flex-wrap items-center gap-2 m-2 box-border">
      <n-pagination :page-count="pageCount" :page="currentPage" @update:page="getWatchLaterInfo($event)" />
      <div class="ml-auto flex flex-wrap items-center gap-2">
        <n-button size="small" :disabled="currentPageDownloadableIds.length === 0" @click="toggleSelectCurrentPage">
          {{ allCurrentPageChecked ? '取消本页' : '全选本页' }}
        </n-button>
        <n-button
          size="small"
          :disabled="selectingAll || downloadingChecked"
          :loading="selectingAll"
          @click="selectAllInWatchLater">
          {{ selectAllProgressText }}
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
.watch-later-panel-selection-container .selected {
  @apply bg-[rgb(204,232,255)];
}
</style>

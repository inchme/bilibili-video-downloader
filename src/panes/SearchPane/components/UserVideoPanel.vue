<script setup lang="ts">
import { commands, GetUserVideoInfoParams, UserVideoSearchResult } from '../../../bindings.ts'
import { computed, inject, onUnmounted, ref, useTemplateRef, watch } from 'vue'
import EpisodeCard, { EpisodeInfo } from './EpisodeCard.vue'
import {
  BatchAddItemResult,
  isRateLimitError,
  runBatchAdd,
  useEpisodeCard,
  useEpisodeDropdown,
  useEpisodeSelection,
} from '../../../utils.tsx'
import { PartialSelectionOptions, SelectionArea } from '@viselect/vue'
import { searchPaneRefKey } from '../../../injection_keys.ts'
import { NButton, NDropdown, NPagination, useMessage } from 'naive-ui'

const userVideoResult = defineModel<UserVideoSearchResult>('userVideoResult', { required: true })

const message = useMessage()
const searchPaneRef = inject(searchPaneRefKey)

let ownerMid: number | undefined = userVideoResult.value.list.vlist[0]?.mid
const currentPage = ref<number>(userVideoResult.value.page.pn)
const pageCount = computed<number>(() => {
  const count = userVideoResult.value.page.count
  const ps = Math.max(1, userVideoResult.value.page.ps)
  return Math.max(1, Math.ceil(count / ps))
})

const currentPageIds = computed<number[]>(() => {
  return userVideoResult.value.list.vlist.map((ep) => ep.aid)
})

const selectionOptions: PartialSelectionOptions = {
  selectables: '.selectable',
  features: { deselectOnBlur: true },
  boundaries: '.user-video-panel-selection-container',
}
const selectionAreaRef = useTemplateRef('selectionAreaRef')
const { selectedIds, updateSelectedIds, unselectAll } = useEpisodeSelection()
const checkedIds = ref<Set<number>>(new Set())

const allCurrentPageChecked = computed<boolean>(() => {
  return currentPageIds.value.length > 0 && currentPageIds.value.every((id) => checkedIds.value.has(id))
})
const checkedCount = computed<number>(() => checkedIds.value.size)

const selectingAllUser = ref<boolean>(false)
const selectAllProgressText = ref<string>('全选全部投稿')
let userFetchToken = 0
const allUserCache = new Map<number, number[]>()

const downloadingChecked = ref<boolean>(false)
const cancelBatchDownload = ref<boolean>(false)
const batchDownloadProgressText = ref<string>('')

onUnmounted(() => {
  userFetchToken += 1
  cancelBatchDownload.value = true
})

watch(userVideoResult, (newResult) => {
  currentPage.value = newResult.page.pn
  selectedIds.value.clear()
  selectionAreaRef.value?.selection?.clearSelection()
  selectionAreaRef.value?.$el.scrollTo({ top: 0, behavior: 'instant' })

  const newOwnerMid = newResult.list.vlist[0]?.mid
  if (newOwnerMid !== undefined && newOwnerMid !== ownerMid) {
    ownerMid = newOwnerMid
    checkedIds.value.clear()
    allUserCache.clear()
    userFetchToken += 1
    selectingAllUser.value = false
    selectAllProgressText.value = '全选全部投稿'
    cancelBatchDownload.value = true
  }
})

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
    currentPageIds.value.forEach((aid) => selectedIds.value.add(aid))
    dropdownShowing.value = false
  },
)

const { downloadEpisode, checkboxChecked, handleCheckboxClick, handleContextMenu } = useEpisodeCard(
  async (episodeInfo: EpisodeInfo) => {
    await downloadNormalEpisode(episodeInfo.aid)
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

async function selectAllInUser() {
  if (selectingAllUser.value || downloadingChecked.value) {
    return
  }
  const targetMid = ownerMid ?? userVideoResult.value.list.vlist[0]?.mid
  if (targetMid === undefined) {
    message.warning('当前没有可加载的投稿')
    return
  }

  const cached = allUserCache.get(targetMid)
  if (cached !== undefined) {
    cached.forEach((id) => checkedIds.value.add(id))
    message.success(`已全选投稿共 ${cached.length} 个视频`)
    return
  }

  const MAX_PAGES = 200
  let totalPages = Math.min(MAX_PAGES, pageCount.value)
  const token = ++userFetchToken
  selectingAllUser.value = true
  selectAllProgressText.value = `加载 0/${totalPages} 页`

  const idSet = new Set<number>()
  let completed = true
  let hitCap = false

  try {
    for (let page = 1; page <= totalPages && page <= MAX_PAGES; page += 1) {
      if (token !== userFetchToken || targetMid !== ownerMid) {
        return
      }

      let pageData: UserVideoSearchResult
      if (page === userVideoResult.value.page.pn && targetMid === ownerMid) {
        pageData = userVideoResult.value
      } else {
        const result = await commands.getUserVideoInfo({ mid: targetMid, pn: page })
        if (token !== userFetchToken || targetMid !== ownerMid) {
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

      const rawPages = Math.max(1, Math.ceil(pageData.page.count / Math.max(1, pageData.page.ps)))
      if (rawPages > MAX_PAGES) {
        hitCap = true
      }
      totalPages = Math.max(totalPages, Math.min(MAX_PAGES, rawPages))

      const vlist = pageData.list.vlist
      for (const ep of vlist) {
        idSet.add(ep.aid)
      }

      selectAllProgressText.value = `加载 ${page}/${totalPages} 页`
      if (vlist.length === 0) {
        break
      }
      if (page < totalPages && page < MAX_PAGES) {
        await new Promise((resolve) => setTimeout(resolve, 200))
      }
    }

    if (token !== userFetchToken || targetMid !== ownerMid) {
      return
    }

    const ids = Array.from(idSet)
    ids.forEach((id) => checkedIds.value.add(id))
    if (completed) {
      allUserCache.set(targetMid, ids)
    }
    if (hitCap) {
      message.warning(`已达 ${MAX_PAGES} 页上限，已全选前 ${ids.length} 个投稿视频`)
    } else {
      message.success(`已全选投稿共 ${ids.length} 个视频`)
    }
  } finally {
    if (token === userFetchToken) {
      selectingAllUser.value = false
      selectAllProgressText.value = '全选全部投稿'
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
        const card = episodeCardRefsMap.value.get(aid)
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

async function getUserVideoInfo(page: number) {
  const mid = ownerMid ?? userVideoResult.value.list.vlist[0]?.mid
  if (mid === undefined) {
    message.warning('当前没有可翻页的 UP 主信息')
    return
  }

  const prevPage = currentPage.value
  currentPage.value = page
  const params: GetUserVideoInfoParams = { mid, pn: page }
  const result = await commands.getUserVideoInfo(params)
  if (result.status === 'error') {
    console.error(result.error)
    currentPage.value = prevPage
    message.error('获取投稿列表失败，请稍后重试')
    return
  }
  userVideoResult.value = result.data
}
</script>

<template>
  <div class="flex flex-col h-full select-none overflow-auto">
    <SelectionArea ref="selectionAreaRef" :options="selectionOptions" @move="updateSelectedIds" @start="unselectAll" />
    <div
      class="user-video-panel-selection-container flex flex-col flex-1 px-2 overflow-auto"
      @contextmenu="showDropdown">
      <div class="animate-pulse text-violet">左键拖动进行框选，右键打开菜单</div>
      <div class="flex flex-wrap gap-2">
        <EpisodeCard
          ref="episodeCardRefs"
          v-for="ep in userVideoResult.list.vlist"
          :key="ep.aid"
          :data-key="ep.aid"
          :class="['selectable', selectedIds.has(ep.aid) ? 'selected shadow-md' : 'hover:bg-gray-1']"
          :search-result="userVideoResult"
          :episode="ep"
          :episode-type="'UserVideo'"
          :download-episode="downloadEpisode"
          :checkbox-checked="checkboxChecked"
          :handle-checkbox-click="handleCheckboxClick"
          :handle-context-menu="handleContextMenu"
          :search="searchPaneRef?.search" />
      </div>
    </div>

    <div class="flex flex-wrap items-center gap-2 m-2 box-border">
      <n-pagination :page-count="pageCount" :page="currentPage" @update:page="getUserVideoInfo($event)" />
      <div class="ml-auto flex flex-wrap items-center gap-2">
        <n-button size="small" :disabled="currentPageIds.length === 0" @click="toggleSelectCurrentPage">
          {{ allCurrentPageChecked ? '取消本页' : '全选本页' }}
        </n-button>
        <n-button
          size="small"
          :disabled="selectingAllUser || downloadingChecked"
          :loading="selectingAllUser"
          @click="selectAllInUser">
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
.user-video-panel-selection-container .selected {
  @apply bg-[rgb(204,232,255)];
}
</style>

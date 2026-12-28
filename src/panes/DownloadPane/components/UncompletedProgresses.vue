<script setup lang="tsx">
import { ref, watchEffect, computed, nextTick, DeepReadonly, watch, useTemplateRef } from 'vue'
import { PartialSelectionOptions, SelectionArea, SelectionEvent } from '@viselect/vue'
import { commands } from '../../../bindings.ts'
import { DropdownOption, NButton, NDropdown, NIcon, NInput, NSelect, SelectOption } from 'naive-ui'
import { PhPause, PhChecks, PhTrash, PhCaretRight, PhArrowClockwise } from '@phosphor-icons/vue'
import { useStore } from '../../../store.ts'
import DownloadProgress from './DownloadProgress.vue'
import { ProgressData } from '../DownloadPane.vue'

const store = useStore()

type StatusFilter = 'All' | 'Downloading' | 'Pending' | 'Paused' | 'Failed'
const statusFilter = ref<StatusFilter>('All')
const searchKeyword = ref<string>('')

const selectionOptions: PartialSelectionOptions = {
  selectables: '.selectable',
  features: { deselectOnBlur: true },
  boundaries: '.uncompleted-progresses-selection-container',
}
const selectionAreaRef = useTemplateRef('selectionAreaRef')
const selectedIds = ref<Set<string>>(new Set())
const { dropdownX, dropdownY, dropdownShowing, dropdownOptions, showDropdown } = useDropdown()

const uncompletedProgresses = computed<[string, DeepReadonly<ProgressData>][]>(() =>
  Array.from(store.progresses.entries())
    .filter(([, { state }]) => state !== 'Completed')
    .sort((a, b) => {
      // 下载中的任务排在最前面
      if (a[1].state === 'Downloading' && b[1].state !== 'Downloading') {
        return -1
      }
      if (b[1].state === 'Downloading' && a[1].state !== 'Downloading') {
        return 1
      }
      // 其次是排队中的任务
      if (a[1].state === 'Pending' && b[1].state !== 'Pending') {
        return -1
      }
      if (b[1].state === 'Pending' && a[1].state !== 'Pending') {
        return 1
      }
      // 再其次是已开始的任务(即有进度的任务)
      if (a[1].taskIndicator !== '' && b[1].taskIndicator === '') {
        return -1
      }
      if (b[1].taskIndicator !== '' && a[1].taskIndicator === '') {
        return 1
      }
      // 如果任务都已开始(即有进度的任务)，则按进度排序
      if (a[1].taskIndicator !== '' && b[1].taskIndicator !== '') {
        return b[1].percentage - a[1].percentage
      }
      // 上述条件都不满足时，按创建时间排序
      return b[1].create_ts - a[1].create_ts
    }),
)

const statusFilterOptions = computed<SelectOption[]>(() => {
  let downloading = 0
  let pending = 0
  let paused = 0
  let failed = 0
  for (const [, p] of uncompletedProgresses.value) {
    if (p.state === 'Downloading') downloading += 1
    else if (p.state === 'Pending') pending += 1
    else if (p.state === 'Paused') paused += 1
    else if (p.state === 'Failed') failed += 1
  }
  return [
    { label: `全部 (${uncompletedProgresses.value.length})`, value: 'All' },
    { label: `下载中 (${downloading})`, value: 'Downloading' },
    { label: `排队中 (${pending})`, value: 'Pending' },
    { label: `已暂停 (${paused})`, value: 'Paused' },
    { label: `下载失败 (${failed})`, value: 'Failed' },
  ]
})

const filteredProgresses = computed<[string, DeepReadonly<ProgressData>][]>(() => {
  const keyword = searchKeyword.value.trim().toLowerCase()
  return uncompletedProgresses.value.filter(([, p]) => {
    if (statusFilter.value !== 'All' && p.state !== statusFilter.value) {
      return false
    }
    if (keyword === '') {
      return true
    }
    return (
      p.episode_title.toLowerCase().includes(keyword) ||
      p.collection_title.toLowerCase().includes(keyword) ||
      (p.part_title ?? '').toLowerCase().includes(keyword) ||
      (p.bvid ?? '').toLowerCase().includes(keyword)
    )
  })
})

const resumableIds = computed<string[]>(() =>
  uncompletedProgresses.value
    .filter(([, { state }]) => state === 'Paused' || state === 'Failed')
    .map(([taskId]) => taskId),
)

const pausableIds = computed<string[]>(() =>
  uncompletedProgresses.value
    .filter(([, { state }]) => state === 'Downloading' || state === 'Pending')
    .map(([taskId]) => taskId),
)

const failedIds = computed<string[]>(() =>
  uncompletedProgresses.value.filter(([, { state }]) => state === 'Failed').map(([taskId]) => taskId),
)

function resumeAllTasks() {
  if (resumableIds.value.length > 0) {
    commands.resumeDownloadTasks(resumableIds.value)
  }
}

function pauseAllTasks() {
  if (pausableIds.value.length > 0) {
    commands.pauseDownloadTasks(pausableIds.value)
  }
}

function retryFailedTasks() {
  if (failedIds.value.length > 0) {
    commands.resumeDownloadTasks(failedIds.value)
  }
}

const PAGE_SIZE = 20
const currentPage = ref<number>(1)
const pageCount = computed<number>(() => {
  return Math.max(1, Math.ceil(filteredProgresses.value.length / PAGE_SIZE))
})
watch([statusFilter, searchKeyword], () => {
  currentPage.value = 1
})
watchEffect(() => {
  if (currentPage.value > pageCount.value) {
    currentPage.value = Math.max(1, pageCount.value)
  }
})

const currentPageProgresses = computed<[string, DeepReadonly<ProgressData>][]>(() => {
  const start = (currentPage.value - 1) * PAGE_SIZE
  const end = start + PAGE_SIZE
  return filteredProgresses.value.slice(start, end)
})

watchEffect(() => {
  // 保证selectedIds中的任务ID都在filteredProgresses中，避免误操作被筛选隐藏的任务
  const filteredIds = new Set(filteredProgresses.value.map(([taskId]) => taskId))
  for (const taskId of selectedIds.value) {
    if (!filteredIds.has(taskId)) {
      selectedIds.value.delete(taskId)
    }
  }
})

watch(currentPage, () => {
  selectionAreaRef.value?.$el.scrollTo({ top: 0, behavior: 'instant' })
})

function extractIds(elements: Element[]): string[] {
  return elements
    .map((element) => element.getAttribute('data-key'))
    .filter(Boolean)
    .filter((id) => id !== null)
}

function updateSelectedIds({
  store: {
    changed: { added, removed },
  },
}: SelectionEvent) {
  extractIds(added).forEach((taskId) => selectedIds.value.add(taskId))
  extractIds(removed).forEach((taskId) => selectedIds.value.delete(taskId))
}

function unselectAll({ event, selection }: SelectionEvent) {
  if (!event?.ctrlKey && !event?.metaKey) {
    selection.clearSelection()
    selectedIds.value.clear()
  }
}

function useDropdown() {
  const dropdownX = ref<number>(0)
  const dropdownY = ref<number>(0)
  const dropdownShowing = ref<boolean>(false)
  const dropdownOptions: DropdownOption[] = [
    {
      label: '全选',
      key: 'check all',
      icon: () => (
        <NIcon size="20">
          <PhChecks />
        </NIcon>
      ),
      props: {
        onClick: () => {
          filteredProgresses.value.forEach(([taskId]) => selectedIds.value.add(taskId))
          dropdownShowing.value = false
        },
      },
    },
    {
      label: '继续',
      key: 'resume',
      icon: () => (
        <NIcon size="20">
          <PhCaretRight />
        </NIcon>
      ),
      props: {
        onClick: () => {
          if (selectedIds.value.size > 0) {
            commands.resumeDownloadTasks(Array.from(selectedIds.value))
          }
          dropdownShowing.value = false
        },
      },
    },
    {
      label: '暂停',
      key: 'pause',
      icon: () => (
        <NIcon size="20">
          <PhPause />
        </NIcon>
      ),
      props: {
        onClick: () => {
          if (selectedIds.value.size > 0) {
            commands.pauseDownloadTasks(Array.from(selectedIds.value))
          }
          dropdownShowing.value = false
        },
      },
    },
    {
      label: '重来',
      key: 'restart',
      icon: () => (
        <NIcon size="20">
          <PhArrowClockwise />
        </NIcon>
      ),
      props: {
        onClick: () => {
          if (selectedIds.value.size > 0) {
            commands.restartDownloadTasks(Array.from(selectedIds.value).reverse())
          }
          dropdownShowing.value = false
        },
      },
    },
    {
      label: '删除',
      key: 'delete',
      icon: () => (
        <NIcon size="20">
          <PhTrash />
        </NIcon>
      ),
      props: {
        onClick: () => {
          if (selectedIds.value.size > 0) {
            commands.deleteDownloadTasks(Array.from(selectedIds.value))
          }
          dropdownShowing.value = false
        },
      },
    },
  ]

  async function showDropdown(e: MouseEvent) {
    dropdownShowing.value = false
    await nextTick()
    dropdownShowing.value = true
    dropdownX.value = e.clientX
    dropdownY.value = e.clientY
  }

  return {
    dropdownX,
    dropdownY,
    dropdownShowing,
    dropdownOptions,
    showDropdown,
  }
}

defineExpose({
  pageCount,
  currentPage,
})
</script>

<template>
  <div class="h-full flex flex-col overflow-hidden">
    <div class="px-2 flex-shrink-0">
      <span class="animate-pulse text-violet">左键拖动进行框选，右键打开菜单，双击暂停/继续，失败的任务也可以继续</span>
    </div>
    <div v-if="uncompletedProgresses.length > 0" class="flex items-center flex-wrap gap-2 px-2 my-1 flex-shrink-0">
      <n-select size="tiny" style="width: 112px" v-model:value="statusFilter" :options="statusFilterOptions" />
      <n-input size="tiny" style="width: 180px" v-model:value="searchKeyword" clearable placeholder="筛选标题/BV..." />
      <div class="ml-auto flex items-center gap-2">
        <n-button size="tiny" :disabled="resumableIds.length === 0" @click="resumeAllTasks">全部继续</n-button>
        <n-button size="tiny" :disabled="pausableIds.length === 0" @click="pauseAllTasks">全部暂停</n-button>
        <n-button v-if="failedIds.length > 0" size="tiny" type="error" @click="retryFailedTasks">
          重试失败 ({{ failedIds.length }})
        </n-button>
      </div>
    </div>

    <SelectionArea ref="selectionAreaRef" :options="selectionOptions" @move="updateSelectedIds" @start="unselectAll" />
    <div
      class="flex-1 min-h-0 flex flex-col uncompleted-progresses-selection-container px-2"
      @contextmenu="showDropdown">
      <DownloadProgress
        v-for="[taskId, p] in currentPageProgresses"
        :key="taskId"
        :data-key="taskId"
        :p="p"
        v-model:selected-ids="selectedIds" />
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
.uncompleted-progresses-selection-container {
  @apply select-none overflow-auto;
}

.uncompleted-progresses-selection-container .selected {
  @apply bg-[rgb(204,232,255)];
}
</style>

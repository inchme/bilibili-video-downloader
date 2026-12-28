<script setup lang="ts">
import { onMounted, ref, useTemplateRef } from 'vue'
import { commands, DownloadProgress, DownloadTaskState, events } from '../../bindings.ts'
import { useStore } from '../../store.ts'
import UncompletedProgresses from './components/UncompletedProgresses.vue'
import CompletedProgresses from './components/CompletedProgresses.vue'
import DownloadDirInput from './components/DownloadDirInput.vue'
import { PhCheckCircle, PhCloudArrowDown } from '@phosphor-icons/vue'
import { NBadge, NInputNumber, NPagination, NTabPane, NTabs, NTooltip } from 'naive-ui'

export type ProgressData = DownloadProgress & {
  state: DownloadTaskState
  percentage: number
  stateIndicator: string
  taskIndicator: string
}

const store = useStore()

const currentTabName = ref<'uncompleted' | 'completed'>('uncompleted')

const uncompletedProgressesRef = useTemplateRef<InstanceType<typeof UncompletedProgresses>>('uncompletedProgressesRef')
const completedProgressesRef = useTemplateRef<InstanceType<typeof CompletedProgresses>>('completedProgressesRef')

function handleTaskConcurrencyUpdate(value: number | null) {
  if (store.config === undefined || value === null || !Number.isFinite(value)) {
    return
  }
  store.config.task_concurrency = Math.min(8, Math.max(1, Math.round(value)))
}

function handleChunkConcurrencyUpdate(value: number | null) {
  if (store.config === undefined || value === null || !Number.isFinite(value)) {
    return
  }
  store.config.chunk_concurrency = Math.min(32, Math.max(1, Math.round(value)))
}

function applyTaskProgressIndicator(progressData: ProgressData, includePostMedia: boolean) {
  const videoTask = progressData.video_task
  const audioTask = progressData.audio_task
  const videoProcessTask = progressData.video_process_task
  const danmakuTask = progressData.danmaku_task
  const subtitleTask = progressData.subtitle_task
  const coverTask = progressData.cover_task
  const nfoTask = progressData.nfo_task
  const jsonTask = progressData.json_task

  const danmakuSelected = danmakuTask.xml_selected || danmakuTask.ass_selected || danmakuTask.json_selected
  const videoProcessSelected =
    videoProcessTask.merge_selected || videoProcessTask.embed_chapter_selected || videoProcessTask.embed_skip_selected
  const videoActive =
    videoTask.selected && !videoTask.completed && videoTask.content_length > 0 && videoTask.chunks.length > 0
  const audioActive =
    audioTask.selected && !audioTask.completed && audioTask.content_length > 0 && audioTask.chunks.length > 0
  const mediaDone = (!videoTask.selected || videoTask.completed) && (!audioTask.selected || audioTask.completed)

  if (videoActive && audioActive) {
    const vTotal = videoTask.chunks.length
    const vDone = videoTask.chunks.filter((chunk) => chunk.completed).length
    const aTotal = audioTask.chunks.length
    const aDone = audioTask.chunks.filter((chunk) => chunk.completed).length
    progressData.percentage = ((vDone + aDone) / (vTotal + aTotal)) * 100
    progressData.taskIndicator = `视频 ${vDone}/${vTotal} · 音频 ${aDone}/${aTotal}`
  } else if (videoActive) {
    const chunkCount = videoTask.chunks.length
    const completedChunks = videoTask.chunks.filter((chunk) => chunk.completed).length
    progressData.percentage = (completedChunks / chunkCount) * 100
    progressData.taskIndicator = `视频分片 ${completedChunks}/${chunkCount}`
  } else if (audioActive) {
    const chunkCount = audioTask.chunks.length
    const completedChunks = audioTask.chunks.filter((chunk) => chunk.completed).length
    progressData.percentage = (completedChunks / chunkCount) * 100
    progressData.taskIndicator = `音频分片 ${completedChunks}/${chunkCount}`
  } else if (includePostMedia && mediaDone) {
    if (videoProcessSelected && !videoProcessTask.completed) {
      const embedSelected = videoProcessTask.embed_chapter_selected || videoProcessTask.embed_skip_selected
      if (videoProcessTask.merge_selected && embedSelected) {
        progressData.percentage = 100
        progressData.taskIndicator = '自动合并+嵌入章节元数据'
      } else if (videoProcessTask.merge_selected) {
        progressData.percentage = 100
        progressData.taskIndicator = '自动合并'
      } else if (embedSelected) {
        progressData.percentage = 100
        progressData.taskIndicator = '嵌入章节元数据'
      }
    } else if (danmakuSelected && !danmakuTask.completed) {
      progressData.percentage = 100
      progressData.taskIndicator = '弹幕'
    } else if (subtitleTask.selected && !subtitleTask.completed) {
      progressData.percentage = 100
      progressData.taskIndicator = '字幕'
    } else if (coverTask.selected && !coverTask.completed) {
      progressData.percentage = 100
      progressData.taskIndicator = '封面'
    } else if (nfoTask.selected && !nfoTask.completed) {
      progressData.percentage = 100
      progressData.taskIndicator = 'nfo刮削'
    } else if (jsonTask.selected && !jsonTask.completed) {
      progressData.percentage = 100
      progressData.taskIndicator = 'json刮削'
    }
  } else if (!mediaDone) {
    progressData.percentage = 0
    progressData.taskIndicator = ''
  }
}

onMounted(async () => {
  await events.downloadEvent.listen(({ payload: { event, data } }) => {
    if (event === 'Speed') {
      store.downloadSpeed = data.speed
    } else if (event === 'TaskCreate') {
      const { progress, state } = data
      const taskId = progress.task_id
      const progressData: ProgressData = {
        ...progress,
        state,
        percentage: 0,
        stateIndicator: '',
        taskIndicator: '',
      }
      if (state !== 'Completed') {
        applyTaskProgressIndicator(progressData, false)
      }
      store.updateProgresses((progresses) => {
        progresses.set(taskId, progressData)
      })
    } else if (event === 'TaskStateUpdate') {
      const { task_id, state } = data

      store.updateProgresses((progresses) => {
        const progressData = progresses.get(task_id)
        if (progressData === undefined) {
          return
        }

        let stateIndicator = ''
        if (state === 'Pending') {
          stateIndicator = '排队中'
        } else if (state === 'Downloading') {
          stateIndicator = '下载中'
        } else if (state === 'Paused') {
          stateIndicator = '已暂停'
        } else if (state === 'Completed') {
          stateIndicator = '下载完成'
        } else if (state === 'Failed') {
          stateIndicator = '下载失败'
        }

        progressData.state = state
        progressData.stateIndicator = stateIndicator
      })
    } else if (event === 'TaskSleeping') {
      const { task_id, remaining_sec } = data
      store.updateProgresses((progresses) => {
        const progressData = progresses.get(task_id)
        if (progressData !== undefined) {
          progressData.taskIndicator = `将在${remaining_sec}秒后继续下载`
        }
      })
    } else if (event === 'TaskDelete') {
      const { task_id } = data
      store.updateProgresses((progresses) => {
        progresses.delete(task_id)
      })
    } else if (event === 'ProgressPreparing') {
      const { task_id } = data
      store.updateProgresses((progresses) => {
        const progressData = progresses.get(task_id)
        if (progressData !== undefined) {
          progressData.taskIndicator = '正在准备下载'
        }
      })
    } else if (event === 'ProgressUpdate') {
      const progress = data.progress
      store.updateProgresses((progresses) => {
        const progressData = progresses.get(progress.task_id)
        if (progressData === undefined) {
          return
        }

        Object.assign(progressData, progress)
        applyTaskProgressIndicator(progressData, true)
      })
    }
  })

  const result = await commands.restoreDownloadTasks()
  if (result.status === 'error') {
    console.error(result.error)
  }
})
</script>

<template>
  <div class="h-full flex flex-col overflow-auto" v-if="store.config !== undefined">
    <div class="flex items-center flex-wrap gap-2 m-2 mb-0">
      <DownloadDirInput />
      <n-tooltip placement="bottom" trigger="hover">
        <div>同时下载的视频任务数，修改后立即生效；建议 3~5，过高可能触发B站风控</div>
        <template #trigger>
          <div class="flex items-center gap-1 whitespace-nowrap">
            <span>同时下载：</span>
            <n-input-number
              style="width: 84px"
              size="small"
              :value="store.config.task_concurrency"
              :min="1"
              :max="8"
              :precision="0"
              @update:value="handleTaskConcurrencyUpdate" />
          </div>
        </template>
      </n-tooltip>
      <n-tooltip placement="bottom" trigger="hover">
        <div>所有任务共享的最大并发分片数，修改后立即生效；建议 12~24，调高可显著提速</div>
        <template #trigger>
          <div class="flex items-center gap-1 whitespace-nowrap">
            <span>分片并发：</span>
            <n-input-number
              style="width: 88px"
              size="small"
              :value="store.config.chunk_concurrency"
              :min="1"
              :max="32"
              :precision="0"
              @update:value="handleChunkConcurrencyUpdate" />
          </div>
        </template>
      </n-tooltip>
      <span class="whitespace-nowrap">下载速度：{{ store.downloadSpeed }}</span>
    </div>
    <n-tabs
      class="h-full overflow-auto"
      type="line"
      v-model:value="currentTabName"
      animated
      size="small"
      placement="bottom">
      <n-tab-pane class="h-full p-0! overflow-auto flex flex-col" name="uncompleted">
        <template #tab>
          <n-badge :value="store.uncompletedProgressesCount" :offset="[5, -3]" class="tab-badge-wrapper">
            <PhCloudArrowDown :weight="currentTabName === 'uncompleted' ? 'fill' : 'regular'" size="20" />
            <span class="ml-1">下载中</span>
          </n-badge>
        </template>
        <UncompletedProgresses ref="uncompletedProgressesRef" />
      </n-tab-pane>

      <n-tab-pane class="h-full p-0! overflow-auto flex flex-col" name="completed">
        <template #tab>
          <PhCheckCircle :weight="currentTabName === 'completed' ? 'fill' : 'regular'" size="20" />
          <span class="ml-1">已完成</span>
        </template>

        <CompletedProgresses ref="completedProgressesRef" />
      </n-tab-pane>

      <template #suffix>
        <n-pagination
          v-if="currentTabName === 'uncompleted' && uncompletedProgressesRef !== null"
          class="ml-auto mr-2"
          :page-count="uncompletedProgressesRef.pageCount"
          v-model:page="uncompletedProgressesRef.currentPage" />

        <n-pagination
          v-else-if="currentTabName === 'completed' && completedProgressesRef !== null"
          class="ml-auto mr-2"
          :page-count="completedProgressesRef.pageCount"
          v-model:page="completedProgressesRef.currentPage" />
      </template>
    </n-tabs>
  </div>
</template>
<style scoped>
:deep(.n-tabs-nav-scroll-wrapper) {
  @apply mt-2 h-9;
}

:deep(.n-tabs-nav__suffix) {
  @apply important-border-0;
}

:deep(.n-tabs-nav-scroll-wrapper) {
  @apply overflow-visible;
}

:deep(.v-x-scroll) {
  @apply overflow-visible;
}
</style>

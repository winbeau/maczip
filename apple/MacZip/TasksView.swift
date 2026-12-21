import SwiftUI

/// 任务窗口：每个任务一张玻璃卡片，带进度和取消。
struct TasksView: View {
    @ObservedObject var center = JobCenter.shared

    var body: some View {
        VStack(spacing: 0) {
            if center.jobs.isEmpty {
                ContentUnavailableView("没有进行中的任务", systemImage: "tray", description: Text("解压和压缩的进度会显示在这里。"))
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    GlassEffectContainer(spacing: 10) {
                        VStack(spacing: 10) {
                            ForEach(center.jobs) { job in
                                JobRow(job: job)
                            }
                        }
                        .padding(14)
                    }
                }
            }
        }
        .frame(minWidth: 420, idealWidth: 440, minHeight: 120)
    }
}

private struct JobRow: View {
    @ObservedObject var job: Job

    var body: some View {
        // 每秒刷新一次，让剩余时间在引擎没有新进度时也会更新
        TimelineView(.periodic(from: .now, by: 1)) { _ in
            HStack(alignment: .center, spacing: 12) {
                Image(systemName: icon)
                    .font(.system(size: 22, weight: .medium))
                    .foregroundStyle(tint)
                    .frame(width: 30)
                VStack(alignment: .leading, spacing: 5) {
                    Text(job.title)
                        .font(.headline)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    if job.isRunning {
                        if let fraction = job.fraction {
                            ProgressView(value: fraction)
                        } else {
                            ProgressView().progressViewStyle(.linear)
                        }
                    }
                    Text(job.detail)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .lineLimit(job.isRunning ? 1 : 3)
                        .monospacedDigit()
                    if job.isRunning, !job.current.isEmpty, job.total > 0 {
                        Text(job.current)
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                Spacer(minLength: 4)
                trailing
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
            .glassEffect(.regular, in: .rect(cornerRadius: 16))
        }
    }

    @ViewBuilder private var trailing: some View {
        switch job.state {
        case .running:
            Button {
                job.cancel()
            } label: {
                Image(systemName: "xmark")
            }
            .buttonStyle(.glass)
            .buttonBorderShape(.circle)
            .help("取消")
        case .done:
            if !job.outputs.isEmpty {
                Button {
                    NSWorkspace.shared.activateFileViewerSelecting(job.outputs)
                } label: {
                    Image(systemName: "magnifyingglass")
                }
                .buttonStyle(.glass)
                .buttonBorderShape(.circle)
                .help("在访达中显示")
            }
        case .failed, .cancelled:
            Button {
                JobCenter.shared.remove(job)
            } label: {
                Image(systemName: "xmark")
            }
            .buttonStyle(.glass)
            .buttonBorderShape(.circle)
            .help("移除")
        }
    }

    private var icon: String {
        switch job.state {
        case .running: return job.symbol
        case .done: return "checkmark.circle.fill"
        case .failed: return "exclamationmark.triangle.fill"
        case .cancelled: return "xmark.circle.fill"
        }
    }

    private var tint: Color {
        switch job.state {
        case .running: return .accentColor
        case .done: return .green
        case .failed: return .orange
        case .cancelled: return .secondary
        }
    }
}

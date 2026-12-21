import SwiftUI

/// 主窗口：一块可以拖入文件的玻璃面板，两个主要操作，和最近打开过的压缩包。
struct HomeView: View {
    @State private var targeted = false
    @State private var recents: [URL] = []

    var body: some View {
        ZStack {
            Backdrop()
            VStack(spacing: 18) {
                dropCard
                GlassEffectContainer(spacing: 14) {
                    HStack(spacing: 14) {
                        Button {
                            AppDelegate.shared.openArchives()
                        } label: {
                            Label("打开压缩包…", systemImage: "shippingbox")
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.glassProminent)
                        Button {
                            AppDelegate.shared.newArchive()
                        } label: {
                            Label("压缩文件…", systemImage: "doc.zipper")
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.glass)
                    }
                    .controlSize(.extraLarge)
                }
                if !recents.isEmpty {
                    recentList
                }
            }
            .padding(.horizontal, 28)
            .padding(.top, 44)
            .padding(.bottom, 26)
        }
        .frame(width: 540)
        .fixedSize(horizontal: false, vertical: true)
        .dropDestination(for: URL.self) { urls, _ in
            AppDelegate.shared.handle(files: urls)
            return true
        } isTargeted: { targeted = $0 }
        .onAppear(perform: reload)
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in reload() }
    }

    private var dropCard: some View {
        VStack(spacing: 10) {
            Image(nsImage: NSApp.applicationIconImage)
                .resizable()
                .frame(width: 104, height: 104)
                .scaleEffect(targeted ? 1.08 : 1)
            Text(targeted ? "松开即可" : "把文件拖到这里")
                .font(.title2.weight(.semibold))
            Text("压缩包会直接打开，其他文件和文件夹会被压缩")
                .font(.callout)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 30)
        .glassEffect(targeted ? .regular.tint(Color.accentColor.opacity(0.35)) : .regular, in: .rect(cornerRadius: 28))
        .animation(.snappy(duration: 0.2), value: targeted)
    }

    private var recentList: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("最近打开")
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.secondary)
                .padding(.leading, 6)
            VStack(spacing: 0) {
                ForEach(Array(recents.enumerated()), id: \.element) { index, url in
                    if index > 0 { Divider().padding(.leading, 46) }
                    Button {
                        AppDelegate.shared.handle(files: [url])
                    } label: {
                        HStack(spacing: 10) {
                            Image(nsImage: fileIcon(url))
                                .resizable()
                                .frame(width: 26, height: 26)
                            VStack(alignment: .leading, spacing: 1) {
                                Text(url.lastPathComponent)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                Text((url.deletingLastPathComponent().path as NSString).abbreviatingWithTildeInPath)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .truncationMode(.head)
                            }
                            Spacer()
                        }
                        .padding(.horizontal, 12)
                        .padding(.vertical, 7)
                        .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                }
            }
            .glassEffect(.regular, in: .rect(cornerRadius: 18))
        }
    }

    private func reload() {
        recents = NSDocumentController.shared.recentDocumentURLs
            .filter { FileManager.default.fileExists(atPath: $0.path) }
            .prefix(4)
            .map { $0 }
    }
}

/// 窗口底色：和图标同色系的柔和渐变，给玻璃一点可以折射的东西。
private struct Backdrop: View {
    var body: some View {
        ZStack {
            LinearGradient(
                colors: [Color(red: 0.18, green: 0.48, blue: 1.0), Color(red: 0.10, green: 0.78, blue: 0.85)],
                startPoint: .top, endPoint: .bottom
            )
            .opacity(0.42)
            RadialGradient(
                colors: [Color.white.opacity(0.45), Color.white.opacity(0)],
                center: UnitPoint(x: 0.15, y: 0.1), startRadius: 0, endRadius: 320
            )
            RadialGradient(
                colors: [Color(red: 0.38, green: 0.32, blue: 1.0).opacity(0.38), Color(red: 0.38, green: 0.32, blue: 1.0).opacity(0)],
                center: UnitPoint(x: 0.9, y: 0.95), startRadius: 0, endRadius: 340
            )
        }
        .ignoresSafeArea()
    }
}

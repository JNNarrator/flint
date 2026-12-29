// Spike: open QLPreviewPanel for the path given as argv[1].
import AppKit
import QuickLookUI

@objc class QuickLookDS: NSObject, QLPreviewPanelDataSource {
    var urls: [String] = []
    func numberOfPreviewItems(in panel: QLPreviewPanel?) -> Int { return urls.count }
    func previewPanel(_ panel: QLPreviewPanel?, previewItemAt index: Int) -> QLPreviewItem {
        return NSURL.fileURL(withPath: urls[index]) as QLPreviewItem
    }
}

let args = CommandLine.arguments
let path = args.count > 1 ? args[1] : "/tmp/spike-quicklook/sample.md"
let ds = QuickLookDS()
ds.urls = [path]
guard let panel = QLPreviewPanel.shared() else { print("no panel"); exit(1) }
panel.dataSource = ds
panel.reloadData()
panel.makeKeyAndOrderFront(nil)
print("opened for \(path)")
RunLoop.current.run(until: Date().addingTimeInterval(12))
print("done")

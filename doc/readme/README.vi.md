# VCUE (`Video + CUE`)

[English](../../README.md) | [简体中文](README.zh-CN.md) | [हिन्दी](README.hi.md) | [Español](README.es.md) | [العربية](README.ar.md) | [Français](README.fr.md) | [Português](README.pt.md) | [Bahasa Indonesia](README.id.md) | [Русский](README.ru.md) | [Deutsch](README.de.md) | [日本語](README.ja.md) | **Tiếng Việt** | [한국어](README.ko.md)

**Bàn làm việc sản xuất video AI 100% Rust trong một tệp nhị phân duy nhất (~20 MiB RSS thông thường, không Electron, không WebView).**

Lập kế hoạch chương, khóa bảng nhân vật đa góc nhìn, kiểm tra bố cục camera 3D, lặp lại việc tạo và sửa khung hình video, sau đó căn chỉnh thoại và nhạc nền theo bản dựng cuối cùng rồi xuất bản dựng BT.709 kèm phụ đề — trong một ứng dụng desktop gốc nhanh gọn và CLI dễ tự động hóa. Tích hợp sẵn giao diện **tiếng Anh** và **tiếng Hàn** (`--lang en|ko`).

![Tổng quan VCUE](../assets/vcue-demo.gif)

*Video minh họa sử dụng 100% cảnh quay mẫu tổng hợp được tạo bằng LTX-2.5.*

## Xem & Duyệt trên Một Dòng Thời Gian

Duyệt toàn bộ chương với dạng sóng **Voice** và **Music** đồng bộ, kịch bản bấm để nhảy tới cảnh, điều chỉnh tốc độ (`1x`–`1/8x`), bước từng khung hình và ghi chú đạo diễn tự động gắn ngữ cảnh.

![Thẻ Watch với dạng sóng thoại và nhạc nền đồng bộ](../assets/vcue-watch.png)

## Bố Cục Không Gian 3D & Kiểm Tra Ràng Buộc

Đặt nhân vật, đạo cụ và máy quay trên sân khấu 3D nhìn từ trên xuống trước khi tốn tài nguyên GPU. Các kiểm tra trực tiếp xác minh tiếp đất, khoảng cách máy quay, trục 180 độ và hướng nhìn, tự động chọn góc bảng nhân vật phù hợp và kết nối **Blender** ngoài khi cần.

![Bố cục 3D và cổng kiểm tra ràng buộc trực tiếp](../assets/vcue-blocking.png)

## Âm Thanh Thoại, BGM Ducking & Phối Trộn Cuối

Chuẩn bị sẵn nguồn thoại và nhạc nền, sau đó căn chỉnh và phối trộn khớp với thời lượng video hoàn thiện sau các vòng lập kế hoạch, dựng ban đầu và duyệt sửa: sàng lọc WAV thoại, hiển thị dạng sóng và độ lớn từng câu, điều phối giảm âm BGM cùng khoảng lặng, và xuất phụ đề UTF-8 `.srt`.

![Thẻ Audio với dạng sóng thoại và vùng BGM](../assets/vcue-audio.png)

## Sửa Lỗi Theo Khung Neo 4 Bước

Thay vì tạo lại cả cảnh quay chỉ vì vài khung hình hỏng, đánh dấu đoạn lỗi (`M`), chọn khung neo sạch trước và sau, chỉ tạo lại đoạn nối bị hỏng, so sánh mối nối hai bên và chọn bản tốt nhất không phá hủy (hỗ trợ Hoàn tác/Làm lại đầy đủ).

![Thẻ Video với quản lý phiên bản và quy trình sửa 4 bước](../assets/vcue-video.png)

## Bắt đầu nhanh

```sh
vcue                                # Mở bàn làm việc gốc
vcue --lang en                      # Chọn ngôn ngữ giao diện (en | ko)
vcue --root /path/to/project        # Mở dự án có sẵn
vcue init-sample --out ./demo       # Tạo dự án mẫu độc lập
vcue status --root ./demo           # Xem tiến độ và bộ nhớ
vcue v4-export --root ./demo        # Xuất cảnh đã chọn + âm thanh trộn ra MP4
vcue export-subtitles --root ./demo # Xuất phụ đề UTF-8 .srt
vcue --help                         # Xem toàn bộ lệnh CLI
```

## Biên dịch từ mã nguồn

Yêu cầu: **Rust** và `ffmpeg` trong `PATH`.

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
```

## Hỗ trợ & Giấy phép

- **Tài trợ:** [GitHub Sponsors](https://github.com/sponsors/abysslover)
- **Giấy phép:** [MIT](../../LICENSE)

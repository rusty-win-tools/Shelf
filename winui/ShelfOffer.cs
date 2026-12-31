using System.Text;
using System.Text.Json;

namespace RustyPreview;

internal static class ShelfOffer
{
    private const int MaxBytes = 2 << 20;

    private static void Check(string[]? paths)
    {
        if (paths == null || paths.Length is 0 or > 64 ||
            paths.Any(path => string.IsNullOrEmpty(path) || Encoding.UTF8.GetByteCount(path) > 4096))
            throw new InvalidDataException("Choose up to 64 paths of at most 4096 bytes each.");
    }

    internal static async Task WriteAsync(Stream stream, string[] paths, CancellationToken stop)
    {
        Check(paths);
        byte[] bytes = JsonSerializer.SerializeToUtf8Bytes(paths);
        if (bytes.Length > MaxBytes) throw new InvalidDataException("Choose fewer paths.");
        await stream.WriteAsync(BitConverter.GetBytes(bytes.Length), stop);
        await stream.WriteAsync(bytes, stop);
    }

    internal static async Task<string[]> ReadAsync(Stream stream, CancellationToken stop)
    {
        byte[] header = new byte[sizeof(int)];
        await stream.ReadExactlyAsync(header, stop);
        int length = BitConverter.ToInt32(header);
        if (length is <= 0 or > MaxBytes) throw new InvalidDataException("Invalid Shelf offer length.");
        byte[] bytes = new byte[length];
        await stream.ReadExactlyAsync(bytes, stop);
        var paths = JsonSerializer.Deserialize<string[]>(bytes) ?? [];
        Check(paths);
        return paths;
    }
}

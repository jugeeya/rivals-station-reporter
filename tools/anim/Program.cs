// usage: AnimExport <Paks dir> <usmap> <out dir> <character folder, e.g. Loxodont> [skeleton path]
// Writes:
//   skeleton.json      bone names, parents, reference pose
//   hurtboxes.json     the HB_ asset as CUE4Parse JSON
//   anims/<name>.json  per frame, per bone: parent-relative position (x,y,z) and rotation quaternion (x,y,z,w)
using System.Text.Json;
using CUE4Parse.Compression;
using CUE4Parse.FileProvider;
using CUE4Parse.MappingsProvider;
using CUE4Parse.MappingsProvider.Usmap;
using CUE4Parse.UE4.Assets.Exports.Animation;
using CUE4Parse.UE4.Objects.Core.Math;
using CUE4Parse.UE4.Versions;
using CUE4Parse_Conversion.Animations;
using CUE4Parse_Conversion.Writers.ActorX.Structs.Animations;

var (paks, usmap, outDir, character) = (args[0], args[1], args[2], args[3]);
OodleHelper.Initialize();
var provider = new DefaultFileProvider(paks, SearchOption.TopDirectoryOnly, new VersionContainer(Enum.Parse<EGame>(Environment.GetEnvironmentVariable("UE_GAME") ?? "GAME_UE5_6"),
    ver: Environment.GetEnvironmentVariable("UE_VER") is { } v ? new CUE4Parse.UE4.Versions.FPackageFileVersion(522, int.Parse(v)) : default));
provider.MappingsContainer = new FileUsmapTypeMappingsProvider(usmap);
provider.Initialize();
provider.Mount();
Directory.CreateDirectory(Path.Combine(outDir, "anims"));

string root = $"Rivals2/Content/Characters/{character}";
var files = provider.Files.Keys.Where(k => k.StartsWith(root + "/", StringComparison.OrdinalIgnoreCase)).ToList();
Console.Error.WriteLine($"{files.Count} files under {root}");

string skelPath = args.Length > 4 ? args[4] : files.First(f => Path.GetFileName(f).StartsWith("SK_") && f.Contains("/Animation/") && f.EndsWith("Skeleton.uasset"));
var skeleton = provider.LoadPackageObject<USkeleton>(skelPath[..^".uasset".Length] + "." + Path.GetFileNameWithoutExtension(skelPath));
var refSkel = skeleton.ReferenceSkeleton;
var names = refSkel.FinalRefBoneInfo.Select(b => b.Name.Text).ToArray();
var parents = refSkel.FinalRefBoneInfo.Select(b => b.ParentIndex).ToArray();
var opts = new JsonSerializerOptions { WriteIndented = false };

static double[] T(FTransform t) => new double[] { t.Translation.X, t.Translation.Y, t.Translation.Z, t.Rotation.X, t.Rotation.Y, t.Rotation.Z, t.Rotation.W };
File.WriteAllText(Path.Combine(outDir, "skeleton.json"), JsonSerializer.Serialize(new
{
    path = skelPath, names, parents, refpose = refSkel.FinalRefBonePose.Select(T).ToArray()
}, opts));

foreach (var hb in files.Where(f => Path.GetFileName(f).StartsWith("HB_") && f.EndsWith(".uasset")))
{
    var pkg = provider.LoadPackage(hb);
    File.WriteAllText(Path.Combine(outDir, "hurtboxes.json"), Newtonsoft.Json.JsonConvert.SerializeObject(pkg.GetExports()));
}

int n = 0;
foreach (var f in files.Where(f => Path.GetFileName(f).StartsWith("AN_") && f.EndsWith(".uasset")))
{
    UAnimSequence? seq;
    try { seq = provider.LoadPackageObject<UAnimSequence>(f[..^".uasset".Length] + "." + Path.GetFileNameWithoutExtension(f)); }
    catch (Exception e) { Console.Error.WriteLine($"skip {f}: {e.Message}"); continue; }
    try
    {
        var set = skeleton.ConvertAnims(seq);
        var s = set.Sequences[0];
        int nb = names.Length;
        var frames = new List<double[][]>();
        for (int fr = 0; fr < s.NumFrames; fr++)
        {
            var local = new FTransform[nb];
            for (int b = 0; b < nb; b++)
            {
                var rp = refSkel.FinalRefBonePose[b];
                FQuat q = rp.Rotation; FVector p = rp.Translation; FVector sc = rp.Scale3D;
                if (b < s.Tracks.Count) s.Tracks[b].GetBoneTransform(fr, s.NumFrames, ref q, ref p, ref sc);
                local[b] = new FTransform(q, p, sc);
            }
            frames.Add(local.Select(T).ToArray());
        }
        File.WriteAllText(Path.Combine(outDir, "anims", Path.GetFileNameWithoutExtension(f) + ".json"),
            JsonSerializer.Serialize(new { name = seq.Name, fps = s.FramesPerSecond, numFrames = s.NumFrames, additive = s.IsAdditive, frames }, opts));
        n++;
    }
    catch (Exception e) { Console.Error.WriteLine($"fail {f}: {e.Message}"); }
}
Console.Error.WriteLine($"exported {n} animations");

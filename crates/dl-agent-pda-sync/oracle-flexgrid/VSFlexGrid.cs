// RT-2195: our own minimal stand-in for the VSFlexGrid 8 Light ActiveX control, so the vendor tool
// SMILECode.exe (VB6) can open on the POS WIN oracle machine. No ComponentOne code: the class ids, the
// default interface id and the DISPIDs below were read from SMILECode.exe itself (which ids and members it
// references); the behaviour is ours. It only stores what the host sets and paints TextMatrix cells.
// C# 5 on purpose: it builds with the csc.exe of .NET Framework 4.x that every Windows Server ships.
using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Windows.Forms;
using Microsoft.Win32;

[assembly: AssemblyTitle("oracle-flexgrid (RT-2195)")]
[assembly: AssemblyVersion("1.0.0.0")]
[assembly: Guid("1C0489F8-9EFD-423D-887A-315387F18C8F")]
[assembly: ComVisible(false)]

namespace VSFlex8LCtl
{
    // Default interface id SMILECode.exe names for the control (its form data). Calls are late bound.
    [ComVisible(true), Guid("2BB64F6E-D841-4FAB-BB3C-F1DAA34040E3"), InterfaceType(ComInterfaceType.InterfaceIsIDispatch)]
    public interface IVSFlexGrid
    {
        [DispId(7)] int Rows { get; set; }
    }

    // Event (source) interface id from the same component record. This control never raises events.
    [ComVisible(true), Guid("41707071-21C9-4AB6-8DD2-81288D72DB58"), InterfaceType(ComInterfaceType.InterfaceIsIDispatch)]
    public interface IVSFlexGridEvents
    {
        [DispId(-600)] void Click();
    }

    // Same vtable as IDispatch under a private id, so the CLR builds it for us and we hand it out for IDispatch.
    [ComImport, Guid("6C1B4E35-6B0A-4F0E-9D4A-2195F1E8C0A1"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    public interface IRawDispatch
    {
        [PreserveSig] int GetTypeInfoCount(out uint count);
        [PreserveSig] int GetTypeInfo(uint index, uint lcid, out IntPtr info);
        [PreserveSig] int GetIDsOfNames(ref Guid riid, IntPtr names, uint count, uint lcid, IntPtr ids);
        [PreserveSig] int Invoke(int dispId, ref Guid riid, uint lcid, ushort flags, IntPtr dispParams, IntPtr result, IntPtr excepInfo, IntPtr argErr);
    }

    // Same vtable as IPersistStreamInit: the host hands us the vendor's saved property stream, which we ignore.
    [ComImport, Guid("0E7A4C2D-91B4-4B8F-A1C3-2195F1E8C0A2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    public interface IRawPersistStreamInit
    {
        [PreserveSig] int GetClassID(out Guid clsid);
        [PreserveSig] int IsDirty();
        [PreserveSig] int Load(IntPtr stream);
        [PreserveSig] int Save(IntPtr stream, int clearDirty);
        [PreserveSig] int GetSizeMax(out long size);
        [PreserveSig] int InitNew();
    }

    [ComVisible(true), Guid("0F026C11-5A66-4C2B-87B5-88DDEBAE72A1"), ProgId("VSFlex8LCtl.VSFlexGrid")]
    [ClassInterface(ClassInterfaceType.None), ComDefaultInterface(typeof(IVSFlexGrid))]
    [ComSourceInterfaces(typeof(IVSFlexGridEvents))]
    public class VSFlexGrid : UserControl, IVSFlexGrid, IRawDispatch, IRawPersistStreamInit, ICustomQueryInterface
    {
        const string LibId = "{1C0489F8-9EFD-423D-887A-315387F18C8F}";
        const int DispRows = 7, DispCols = 8, DispColWidth = 0x78, DispTextMatrix = 0x82;
        const int S_OK = 0, S_FALSE = 1, E_NOTIMPL = unchecked((int)0x80004001);
        static readonly Guid IidDispatch = new Guid("00020400-0000-0000-C000-000000000046");
        static readonly Guid IidDefault = new Guid("2BB64F6E-D841-4FAB-BB3C-F1DAA34040E3");
        static readonly Guid IidPersistStreamInit = new Guid("7FD52380-4E07-101B-AE2D-08002B2EC713");
        static readonly Guid IidPersistStream = new Guid("00000109-0000-0000-C000-000000000046");

        readonly Dictionary<string, object> store = new Dictionary<string, object>();
        readonly Dictionary<string, int> names = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase);

        public VSFlexGrid()
        {
            BackColor = Color.White;
            BorderStyle = BorderStyle.FixedSingle;
            DoubleBuffered = true;
        }

        static void Log(string line)
        {
            try { File.AppendAllText(Path.Combine(Path.GetTempPath(), "oracle-flexgrid.log"), DateTime.Now.ToString("HH:mm:ss.fff ") + line + Environment.NewLine); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }

        public int Rows
        {
            get { object v; return store.TryGetValue(DispRows + "|", out v) ? Convert.ToInt32(v) : 0; }
            set { store[DispRows + "|"] = value; Invalidate(); }
        }

        // ---- QueryInterface: hand out our own IDispatch and IPersistStreamInit, the rest is WinForms' ActiveX support.
        public CustomQueryInterfaceResult GetInterface(ref Guid iid, out IntPtr ppv)
        {
            ppv = IntPtr.Zero;
            if (iid == IidDispatch || iid == IidDefault)
            {
                ppv = Marshal.GetComInterfaceForObject(this, typeof(IRawDispatch), CustomQueryInterfaceMode.Ignore);
                return CustomQueryInterfaceResult.Handled;
            }
            if (iid == IidPersistStreamInit || iid == IidPersistStream)
            {
                ppv = Marshal.GetComInterfaceForObject(this, typeof(IRawPersistStreamInit), CustomQueryInterfaceMode.Ignore);
                return CustomQueryInterfaceResult.Handled;
            }
            Log("QI " + iid.ToString("B"));
            return CustomQueryInterfaceResult.NotHandled;
        }

        // ---- IDispatch: every DISPID is accepted; a put stores the value under (dispid, index args), a get returns it.
        public int GetTypeInfoCount(out uint count) { count = 0; return S_OK; }
        public int GetTypeInfo(uint index, uint lcid, out IntPtr info) { info = IntPtr.Zero; return E_NOTIMPL; }

        public int GetIDsOfNames(ref Guid riid, IntPtr namesPtr, uint count, uint lcid, IntPtr ids)
        {
            for (int i = 0; i < count; i++)
            {
                string name = Marshal.PtrToStringUni(Marshal.ReadIntPtr(namesPtr, i * IntPtr.Size));
                int id;
                if (!names.TryGetValue(name, out id)) { id = 0x10000 + names.Count; names[name] = id; }
                Marshal.WriteInt32(ids, i * 4, id);
                Log("GetIDsOfNames " + name + " -> " + id);
            }
            return S_OK;
        }

        public int Invoke(int dispId, ref Guid riid, uint lcid, ushort flags, IntPtr dispParams, IntPtr result, IntPtr excepInfo, IntPtr argErr)
        {
            IntPtr args = Marshal.ReadIntPtr(dispParams, 0);
            int argCount = Marshal.ReadInt32(dispParams, 2 * IntPtr.Size);
            bool put = (flags & 0xC) != 0;
            var parts = new List<string>();
            object value = null;
            // rgvarg is in reverse order; for a put rgvarg[0] is the new value.
            for (int i = argCount - 1; i >= (put ? 1 : 0); i--) parts.Add(Convert.ToString(Arg(args, i)));
            if (put && argCount > 0) value = Arg(args, 0);
            string key = dispId + "|" + string.Join(",", parts.ToArray());
            if (put)
            {
                store[key] = value;
                Log("put " + key + " = " + Convert.ToString(value));
                Invalidate();
                return S_OK;
            }
            object found;
            bool hit = store.TryGetValue(key, out found);
            Log("get " + key + " flags=" + flags + (hit ? " -> " + Convert.ToString(found) : " (empty)"));
            if (hit && result != IntPtr.Zero && found != null) Marshal.GetNativeVariantForObject(found, result);
            return S_OK;
        }

        static object Arg(IntPtr args, int i)
        {
            try { return Marshal.GetObjectForNativeVariant(new IntPtr(args.ToInt64() + i * 16)); }
            catch (ArgumentException e) { Log("arg " + i + ": " + e.Message); return null; }
            catch (NotSupportedException e) { Log("arg " + i + ": " + e.Message); return null; }
        }

        // ---- IPersistStreamInit: the saved vendor properties are not ours to read; start from defaults.
        int IRawPersistStreamInit.GetClassID(out Guid clsid) { clsid = GetType().GUID; return S_OK; }
        int IRawPersistStreamInit.IsDirty() { return S_FALSE; }
        int IRawPersistStreamInit.Load(IntPtr stream) { Log("IPersistStreamInit.Load"); return S_OK; }
        int IRawPersistStreamInit.Save(IntPtr stream, int clearDirty) { return S_OK; }
        int IRawPersistStreamInit.GetSizeMax(out long size) { size = 0; return S_OK; }
        int IRawPersistStreamInit.InitNew() { Log("IPersistStreamInit.InitNew"); return S_OK; }

        // ---- Display: draw the TextMatrix cells the host has set.
        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            int rows = 0, cols = 0;
            var cells = new Dictionary<long, string>();
            foreach (var kv in store)
            {
                if (!kv.Key.StartsWith(DispTextMatrix + "|")) continue;
                string[] rc = kv.Key.Substring(kv.Key.IndexOf('|') + 1).Split(',');
                int r, c;
                if (rc.Length != 2 || !int.TryParse(rc[0], out r) || !int.TryParse(rc[1], out c)) continue;
                rows = Math.Max(rows, r + 1); cols = Math.Max(cols, c + 1);
                cells[((long)r << 32) | (uint)c] = Convert.ToString(kv.Value);
            }
            object v;
            if (store.TryGetValue(DispRows + "|", out v)) { try { rows = Convert.ToInt32(v); } catch (FormatException) { } catch (InvalidCastException) { } }
            if (store.TryGetValue(DispCols + "|", out v)) { try { cols = Math.Max(cols, Convert.ToInt32(v)); } catch (FormatException) { } catch (InvalidCastException) { } }
            if (rows <= 0 || cols <= 0) return;
            // Column widths come in twips (ColWidth, DISPID 0x78); 15 twips = 1 pixel at 96 dpi.
            int rowH = Font.Height + 4;
            var left = new int[cols + 1];
            for (int c = 0; c < cols; c++)
            {
                int w = 60;
                if (store.TryGetValue(DispColWidth + "|" + c, out v)) { try { w = Math.Max(8, Convert.ToInt32(v) / 15); } catch (FormatException) { } catch (InvalidCastException) { } }
                left[c + 1] = left[c] + w;
            }
            for (int r = 0; r < rows; r++)
                for (int c = 0; c < cols; c++)
                {
                    var box = new Rectangle(left[c], r * rowH, left[c + 1] - left[c], rowH);
                    if (r == 0) e.Graphics.FillRectangle(SystemBrushes.Control, box);
                    e.Graphics.DrawRectangle(SystemPens.ControlDark, box);
                    string text;
                    if (cells.TryGetValue(((long)r << 32) | (uint)c, out text) && text != null)
                        TextRenderer.DrawText(e.Graphics, text, Font, box, ForeColor, TextFormatFlags.VerticalCenter | TextFormatFlags.EndEllipsis);
                }
        }

        // ---- Registration (32-bit RegAsm /codebase /tlb): mark the class as an ActiveX control for VB6.
        [ComRegisterFunction]
        static void Register(Type t)
        {
            using (RegistryKey k = Registry.ClassesRoot.CreateSubKey("CLSID\\" + t.GUID.ToString("B")))
            {
                k.CreateSubKey("Control").Close();
                using (RegistryKey m = k.CreateSubKey("MiscStatus")) m.SetValue("", "131457");
                using (RegistryKey l = k.CreateSubKey("TypeLib")) l.SetValue("", LibId);
                using (RegistryKey v = k.CreateSubKey("Version")) v.SetValue("", "1.0");
            }
        }

        [ComUnregisterFunction]
        static void Unregister(Type t)
        {
            string id = "CLSID\\" + t.GUID.ToString("B");
            foreach (string sub in new[] { "Control", "MiscStatus", "TypeLib", "Version" })
                Registry.ClassesRoot.DeleteSubKeyTree(id + "\\" + sub, false);
        }
    }
}

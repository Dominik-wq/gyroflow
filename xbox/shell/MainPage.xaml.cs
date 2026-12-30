using System;
using System.Collections.Generic;
using System.Text;
using System.Threading.Tasks;
using Windows.ApplicationModel;
using Windows.Storage;
using Windows.Storage.Streams;
using Windows.System;
using Windows.System.Profile;
using Windows.UI.Xaml;
using Windows.UI.Xaml.Controls;
using Windows.UI.Xaml.Input;
using Windows.UI.Xaml.Navigation;

namespace GyroflowXbox
{
    public sealed partial class MainPage : Page
    {
        private bool _busy;
        private DispatcherTimer _logTimer;
        private string _lastSystemInfo = "";

        public MainPage()
        {
            this.InitializeComponent();
            this.Loaded += MainPage_Loaded;
            this.Unloaded += MainPage_Unloaded;
        }

        private async void MainPage_Loaded(object sender, RoutedEventArgs e)
        {
            this.Loaded -= MainPage_Loaded;
            SelfTestButton.Focus(FocusState.Programmatic);
            UpdateSystemInfo();
            await InitializeAndRunAsync();
        }

        private void MainPage_Unloaded(object sender, RoutedEventArgs e)
        {
            StopLogTimer();
        }

        private async void Page_KeyDown(object sender, KeyRoutedEventArgs e)
        {
            if (e.Key == VirtualKey.F5)
            {
                e.Handled = true;
                await RunSelfTestAsync();
            }
        }

        private async void SelfTestButton_Click(object sender, RoutedEventArgs e)
        {
            await RunSelfTestAsync();
        }

        private void RefreshButton_Click(object sender, RoutedEventArgs e)
        {
            UpdateSystemInfo();
            RefreshLog();
        }

        private async void SaveUsbButton_Click(object sender, RoutedEventArgs e)
        {
            if (_busy)
            {
                return;
            }
            await SaveReportsAsync();
        }

        private void QuitButton_Click(object sender, RoutedEventArgs e)
        {
            Application.Current.Exit();
        }

        private async Task RunSelfTestAsync()
        {
            if (_busy)
            {
                return;
            }
            await InitializeAndRunAsync();
        }

        private async Task InitializeAndRunAsync()
        {
            if (_busy)
            {
                return;
            }
            _busy = true;
            SelfTestButton.IsEnabled = false;
            RefreshButton.IsEnabled = false;
            SaveUsbButton.IsEnabled = false;
            QuitButton.IsEnabled = true;

            try
            {
                StatusText.Text = "Spouštím engine…";
                string localDir = ApplicationData.Current.LocalFolder.Path;
                int initRc = await Task.Run(() => Engine.Init(localDir));
                RefreshLog();
                if (initRc != 0)
                {
                    StatusText.Text = "Inicializace engine selhala (kód " + initRc + ")";
                    UpdateSystemInfo();
                    return;
                }

                StatusText.Text = "Běží self-test (wgpu/DX12, databáze profilů, frame test)…";
                StartLogTimer();
                int rc = await Task.Run(() => Engine.RunSelfTest());
                StopLogTimer();
                RefreshLog();
                StatusText.Text = rc == 0
                    ? "Self-test OK (kód 0)."
                    : "Self-test SELHAL (kód " + rc + "). Podrobnosti jsou v logu.";
                UpdateSystemInfo();
                await SaveReportsAsync();
            }
            catch (Exception ex)
            {
                StopLogTimer();
                StatusText.Text = "Výjimka: " + ex.Message;
            }
            finally
            {
                _busy = false;
                SelfTestButton.IsEnabled = true;
                RefreshButton.IsEnabled = true;
                SaveUsbButton.IsEnabled = true;
                QuitButton.IsEnabled = true;
                SelfTestButton.Focus(FocusState.Programmatic);
            }
        }

        private void StartLogTimer()
        {
            if (_logTimer == null)
            {
                _logTimer = new DispatcherTimer();
                _logTimer.Interval = TimeSpan.FromMilliseconds(400);
                _logTimer.Tick += LogTimer_Tick;
            }
            _logTimer.Start();
        }

        private void StopLogTimer()
        {
            if (_logTimer != null)
            {
                _logTimer.Stop();
            }
        }

        private void LogTimer_Tick(object sender, object e)
        {
            RefreshLog();
        }

        private void RefreshLog()
        {
            string log;
            try
            {
                log = Engine.GetLog();
            }
            catch (Exception ex)
            {
                log = "(nelze přečíst log: " + ex.Message + ")";
            }
            if (LogTextBlock.Text != log)
            {
                LogTextBlock.Text = log;
                LogScrollViewer.ChangeView(null, LogScrollViewer.ScrollableHeight, null);
            }
        }

        private void UpdateSystemInfo()
        {
            StringBuilder sb = new StringBuilder();
            try
            {
                Package package = Package.Current;
                PackageVersion v = package.Id.Version;
                sb.AppendLine("Aplikace: " + package.DisplayName + " " + v.Major + "." + v.Minor + "." + v.Build + "." + v.Revision +
                              " | balíček: " + package.Id.Name + " | arch: " + package.Id.Architecture);
            }
            catch (Exception ex)
            {
                sb.AppendLine("Aplikace: chyba " + ex.Message);
            }

            try
            {
                var versionInfo = AnalyticsInfo.VersionInfo;
                sb.AppendLine("OS: " + versionInfo.DeviceFamily + " " + DecodeVersion(versionInfo.DeviceFamilyVersion));
            }
            catch (Exception ex)
            {
                sb.AppendLine("OS: chyba " + ex.Message);
            }

            try
            {
                var deviceInfo = new Windows.Security.ExchangeActiveSyncProvisioning.EasClientDeviceInformation();
                sb.AppendLine("Zařízení: " + deviceInfo.SystemManufacturer + " / " + deviceInfo.SystemProductName +
                              " (" + deviceInfo.OperatingSystem + ")");
            }
            catch (Exception ex)
            {
                sb.AppendLine("Zařízení: nedostupné (" + ex.Message + ")");
            }

            try
            {
                ulong limit = MemoryManager.AppMemoryUsageLimit;
                ulong expectedLimit = MemoryManager.ExpectedAppMemoryUsageLimit;
                ulong usage = MemoryManager.AppMemoryUsage;
                Windows.System.AppMemoryUsageLevel level = MemoryManager.AppMemoryUsageLevel;
                sb.AppendLine("Paměť aplikace: limit " + FormatBytes(limit) +
                              ", očekávaný limit " + FormatBytes(expectedLimit) +
                              ", využito " + FormatBytes(usage) + ", úroveň " + level);
            }
            catch (Exception ex)
            {
                sb.AppendLine("Paměť aplikace: chyba " + ex.Message);
            }

            try
            {
                sb.AppendLine("Rust engine: " + Engine.Version);
            }
            catch (Exception ex)
            {
                sb.AppendLine("Rust engine: chyba " + ex.Message);
            }

            _lastSystemInfo = sb.ToString();
            SystemInfoText.Text = _lastSystemInfo.TrimEnd();
        }

        private string BuildReport()
        {
            StringBuilder sb = new StringBuilder();
            sb.AppendLine("Gyroflow Xbox – Phase 0 diagnostic report");
            sb.AppendLine("==========================================");
            sb.AppendLine();
            sb.AppendLine(_lastSystemInfo ?? "");
            sb.AppendLine();
            sb.AppendLine("---- engine log ----");
            try
            {
                sb.AppendLine(Engine.GetLog());
            }
            catch (Exception ex)
            {
                sb.AppendLine("(nelze přečíst log: " + ex.Message + ")");
            }
            return sb.ToString();
        }

        private async Task SaveReportsAsync()
        {
            string report = BuildReport();
            List<string> saved = new List<string>();

            try
            {
                StorageFile localFile = await ApplicationData.Current.LocalFolder.CreateFileAsync(
                    "phase0-report.txt", CreationCollisionOption.ReplaceExisting);
                await FileIO.WriteTextAsync(localFile, report, Windows.Storage.Streams.UnicodeEncoding.Utf8);
                saved.Add("interní úložiště");
            }
            catch (Exception ex)
            {
                saved.Add("interní úložiště: chyba " + ex.Message);
            }

            try
            {
                IReadOnlyList<StorageFolder> drives = await KnownFolders.RemovableDevices.GetFoldersAsync();
                if (drives.Count == 0)
                {
                    saved.Add("USB nenalezeno");
                }
                else
                {
                    foreach (StorageFolder drive in drives)
                    {
                        try
                        {
                            StorageFolder outFolder = await drive.CreateFolderAsync(
                                "GyroflowOut", CreationCollisionOption.OpenIfExists);
                            StorageFile file = await outFolder.CreateFileAsync(
                                "phase0-report.txt", CreationCollisionOption.ReplaceExisting);
                            await FileIO.WriteTextAsync(file, report, Windows.Storage.Streams.UnicodeEncoding.Utf8);
                            saved.Add("USB " + drive.Name + " → GyroflowOut\\phase0-report.txt");
                        }
                        catch (Exception ex)
                        {
                            saved.Add("USB " + drive.Name + ": chyba " + ex.Message);
                        }
                    }
                }
            }
            catch (Exception ex)
            {
                saved.Add("USB: chyba " + ex.Message);
            }

            UsbStatusText.Text = "Report uložen: " + string.Join(" | ", saved.ToArray());
        }

        private static string DecodeVersion(string raw)
        {
            ulong value;
            if (!string.IsNullOrEmpty(raw) && ulong.TryParse(raw, out value))
            {
                return ((value >> 48) & 0xFFFF) + "." +
                       ((value >> 32) & 0xFFFF) + "." +
                       ((value >> 16) & 0xFFFF) + "." +
                       (value & 0xFFFF);
            }
            return raw ?? "";
        }

        private static string FormatBytes(ulong bytes)
        {
            return (bytes / 1048576.0).ToString("F0") + " MB";
        }
    }
}

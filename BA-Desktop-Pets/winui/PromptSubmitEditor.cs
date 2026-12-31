using System.Globalization;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace BaDesktopPets.Settings;

internal sealed class PromptSubmitEditor
{
    private const string Title = "提示词提交行为";
    private const string DefaultText = "任务开始了哦...";
    private readonly SettingsApplication app;
    private readonly TextBlock summary = Controls.Text("", 12);
    private readonly CheckBox bubble = new() { Content = "显示气泡" };
    private readonly CheckBox change = new() { Content = "切换模式" };
    private readonly CheckBox play = new() { Content = "播放一次动画" };
    private readonly TextBox text = new() { PlaceholderText = "留空恢复默认文字", MaxLength = 120 };
    private readonly RadioButton cafe = Choice("咖啡厅", "mode");
    private readonly RadioButton battle = Choice("战斗", "mode");
    private readonly RadioButton formation = Choice("列队", "mode");
    private readonly RadioButton pat = Choice("摸头", "animation");
    private readonly RadioButton ex = Choice("EX", "animation");
    private readonly DispatcherTimer typing = new() { Interval = TimeSpan.FromMilliseconds(350) };
    private bool applying;
    internal Expander View { get; }

    private static RadioButton Choice(string label, string group) =>
        new() { Content = label, GroupName = group, MinWidth = 72 };

    internal PromptSubmitEditor(SettingsApplication app)
    {
        this.app = app;
        var header = new StackPanel { Spacing = 4, Margin = new Thickness(0, 9, 0, 9) };
        header.Children.Add(Controls.Text(Title, 14, true));
        summary.Opacity = 0.72;
        header.Children.Add(summary);
        var rows = new Grid { RowSpacing = 8, ColumnSpacing = 16 };
        rows.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        rows.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        var labels = new[] { bubble, change, play };
        FrameworkElement[] fields = [text, Controls.Row(cafe, battle, formation), Controls.Row(pat, ex)];
        for (int i = 0; i < labels.Length; i++)
        {
            rows.Children.Add(labels[i]);
            rows.Children.Add(fields[i]);
            labels[i].Checked += (_, _) => Save();
            labels[i].Unchecked += (_, _) => Save();
        }
        void Arrange(bool narrow)
        {
            int count = narrow ? 2 * labels.Length : labels.Length;
            if (rows.RowDefinitions.Count == count) return;
            rows.RowDefinitions.Clear();
            for (int i = 0; i < count; i++)
                rows.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            for (int i = 0; i < labels.Length; i++)
            {
                Grid.SetRow(labels[i], narrow ? 2 * i : i);
                Grid.SetRow(fields[i], narrow ? 2 * i + 1 : i);
                Grid.SetColumn(fields[i], narrow ? 0 : 1);
                Grid.SetColumnSpan(fields[i], narrow ? 2 : 1);
            }
        }
        Arrange(false);
        rows.SizeChanged += (_, args) =>
        {
            Arrange(args.NewSize.Width < 410);
            foreach (var group in fields.OfType<StackPanel>())
                group.Orientation = args.NewSize.Width < 240 ? Orientation.Vertical : Orientation.Horizontal;
        };
        var hint = Controls.Text("可多选。先切换模式，再播放动画。角色不支持的项目会跳过。", 12);
        hint.Opacity = 0.72;
        var content = new StackPanel { Spacing = 8 };
        content.Children.Add(rows);
        content.Children.Add(hint);
        View = new Expander
        {
            Header = header, Content = content, CornerRadius = new CornerRadius(8),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch
        };
        View.SizeChanged += (_, args) =>
        {
            if (args.PreviousSize.Width != args.NewSize.Width) Refresh();
        };
        AutomationProperties.SetName(View, Title);
        AutomationProperties.SetName(text, "气泡文字");
        foreach (var choice in new[] { cafe, battle, formation, pat, ex })
            choice.Checked += (_, _) => Save();
        text.TextChanging += (_, _) =>
        {
            if (applying) return;
            Refresh();
            typing.Stop();
            typing.Start();
        };
        typing.Tick += (_, _) => Flush();
        text.LostFocus += (_, _) => Flush();
        View.Collapsed += (_, _) => Flush();
        View.Unloaded += (_, _) => { Flush(); View.IsExpanded = false; };
    }

    internal void Apply(JsonElement saved)
    {
        // While editing, an older state echo must not overwrite newer input.
        if (View.IsExpanded) return;
        applying = true;
        var actions = saved.Items("actions").Select(item => item.GetString()).ToHashSet();
        bubble.IsChecked = actions.Contains("bubble");
        change.IsChecked = actions.Contains("mode");
        play.IsChecked = actions.Contains("animation");
        string message = saved.String("text", DefaultText);
        if (text.Text != message) text.Text = message;
        var mode = saved.String("mode");
        (mode == "battle" ? battle : mode == "formation" ? formation : cafe).IsChecked = true;
        (saved.String("animation") == "ex" ? ex : pat).IsChecked = true;
        Refresh();
        applying = false;
    }

    private string Mode => battle.IsChecked == true ? "battle" : formation.IsChecked == true ? "formation" : "cafe";

    private void Refresh()
    {
        text.IsEnabled = bubble.IsChecked == true;
        cafe.IsEnabled = battle.IsEnabled = formation.IsEnabled = change.IsChecked == true;
        pat.IsEnabled = ex.IsEnabled = play.IsChecked == true;
        var parts = new List<string>();
        if (change.IsChecked == true) parts.Add($"切换到{Controls.Mode(Mode)}");
        if (play.IsChecked == true) parts.Add(ex.IsChecked == true ? "播放 EX" : "播放摸头");
        var description = string.Join("  ·  ", parts);
        if (bubble.IsChecked == true)
        {
            var message = new StringInfo(string.IsNullOrWhiteSpace(text.Text) ? DefaultText : text.Text.Trim());
            var preview = message.LengthInTextElements > 14 ? message.SubstringByTextElements(0, 14) + "…" : message.String;
            var separator = View.ActualWidth < 455 ? "\n" : "  ·  ";
            description = $"气泡「{preview}」" + (parts.Count > 0 ? separator + description : "");
        }
        summary.Text = description.Length == 0 ? "提交时不响应，进度和结果仍会显示" : description;
        AutomationProperties.SetHelpText(View, summary.Text);
    }

    private void Flush()
    {
        if (typing.IsEnabled) Save();
    }

    private void Save()
    {
        if (applying) return;
        typing.Stop();
        Refresh();
        var actions = new List<string>();
        if (bubble.IsChecked == true) actions.Add("bubble");
        if (play.IsChecked == true) actions.Add("animation");
        if (change.IsChecked == true) actions.Add("mode");
        app.Send(new
        {
            type = "prompt_submit",
            value = new { actions, text = text.Text.Trim(), animation = ex.IsChecked == true ? "ex" : "headpat", mode = Mode }
        });
    }
}

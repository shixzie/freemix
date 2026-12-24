' What a vMix script finds around it, for vmix_clients.sh: the objects that
' https://www.vmix.com/help29/VBNetScripting.html documents, with the parameters given there.
' Each call goes to the HTTP API, as the page says of API.Function.
Imports System
Imports System.Collections.Generic
Imports System.Net.Http
Imports System.Xml

Public Class API
    Private Shared ReadOnly Client As New HttpClient()

    Public Shared Function Ask(query As String) As String
        Dim request As New HttpRequestMessage(HttpMethod.Get, Environment.GetEnvironmentVariable("VMIX_URL") & query)
        request.Headers.Add("Authorization", "Bearer " & Environment.GetEnvironmentVariable("VMIX_TOKEN"))
        Dim reply = Client.SendAsync(request).Result
        Dim body = reply.Content.ReadAsStringAsync().Result
        If Not reply.IsSuccessStatusCode Then Throw New Exception(CInt(reply.StatusCode) & " " & body & " for " & query)
        Return body
    End Function

    Public Shared Function XML() As String
        Return Ask("")
    End Function

    Public Shared Sub [Function](functionName As String, Optional input As String = "", Optional value As String = "", Optional duration As Integer = 0, Optional selectedName As String = "", Optional selectedIndex As Integer = 0)
        Dim query = "?Function=" & functionName
        If input <> "" Then query &= "&Input=" & Uri.EscapeDataString(input)
        If value <> "" Then query &= "&Value=" & Uri.EscapeDataString(value)
        If duration <> 0 Then query &= "&Duration=" & duration
        If selectedName <> "" Then query &= "&SelectedName=" & Uri.EscapeDataString(selectedName)
        If selectedIndex <> 0 Then query &= "&SelectedIndex=" & selectedIndex
        Ask(query)
    End Sub
End Class

Public Class Input
    Private ReadOnly Name As String

    Private Sub New(which As String)
        Name = which
    End Sub

    Public Shared Function Find(inputNameNumberOrKey As String) As Input
        Return New Input(inputNameNumberOrKey)
    End Function

    ' "0 can be used for Preview and -1 for Active": https://www.vmix.com/help29/DeveloperAPI.html
    Public Shared ReadOnly Property Preview As Input
        Get
            Return New Input("0")
        End Get
    End Property

    Public Shared ReadOnly Property Output As Input
        Get
            Return New Input("-1")
        End Get
    End Property

    Public Property Text(Optional fieldName As String = "") As String
        Get
            Dim document As New XmlDocument()
            document.LoadXml(API.XML())
            Return document.SelectSingleNode("//input[@title='" & Name & "']/text[@name='" & fieldName & "']").InnerText
        End Get
        Set(words As String)
            API.Function("SetText", Name, words, 0, fieldName)
        End Set
    End Property

    Public Sub [Function](functionName As String, Optional value As String = "", Optional duration As Integer = 0, Optional selectedName As String = "", Optional selectedIndex As Integer = 0)
        API.Function(functionName, Name, value, duration, selectedName, selectedIndex)
    End Sub
End Class

Public Class Overlay
    Private ReadOnly Number As Integer

    Private Sub New(which As Integer)
        Number = which
    End Sub

    Public Shared Function Find(number As Integer) As Overlay
        Return New Overlay(number)
    End Function

    Public Sub [In](input As String)
        API.Function("OverlayInput" & Number & "In", input)
    End Sub

    Public Sub Out()
        API.Function("OverlayInput" & Number & "Out")
    End Sub

    Public Sub Off()
        API.Function("OverlayInput" & Number & "Off")
    End Sub
End Class

Public Module Around
    Public Sub Sleep(milliseconds As Integer)
        Threading.Thread.Sleep(milliseconds)
    End Sub

    Public Sub Main(arguments As String())
        Dim scripts As New Dictionary(Of String, Action)
        Scripts_List(scripts)
        scripts(arguments(0))()
    End Sub
End Module

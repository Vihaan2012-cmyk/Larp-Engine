//! The console D3D12 objects' function tables: each method in slot order (generated from the GDK's
//! d3d12_xs.h by tools/gen_function_tables.py; do not edit).

#![allow(dead_code)]

pub const GRAPHICS_UNKNOWN: &[&str] = &[
    "QueryInterface", "AddRef", "Release",
];

pub const DXGI_OBJECT: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent",
];

pub const DXGI_DEVICE_SUB_OBJECT: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "GetDevice",
];

pub const DXGI_FACTORY: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "EnumAdapters", "MakeWindowAssociation", "GetWindowAssociation", "CreateSwapChain", "CreateSoftwareAdapter",
];

pub const DXGI_FACTORY1: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "EnumAdapters", "MakeWindowAssociation", "GetWindowAssociation", "CreateSwapChain", "CreateSoftwareAdapter",
    "EnumAdapters1", "IsCurrent",
];

pub const DXGI_FACTORY2: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "EnumAdapters", "MakeWindowAssociation", "GetWindowAssociation", "CreateSwapChain", "CreateSoftwareAdapter",
    "EnumAdapters1", "IsCurrent", "IsWindowedStereoEnabled", "CreateSwapChainForHwnd", "CreateSwapChainForCoreWindow", "GetSharedResourceAdapterLuid",
    "RegisterStereoStatusWindow", "RegisterStereoStatusEvent", "UnregisterStereoStatus", "RegisterOcclusionStatusWindow", "RegisterOcclusionStatusEvent", "UnregisterOcclusionStatus",
    "CreateSwapChainForComposition",
];

pub const DXGI_ADAPTER: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "EnumOutputs", "GetDesc", "CheckInterfaceSupport",
];

pub const DXGI_ADAPTER1: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "EnumOutputs", "GetDesc", "CheckInterfaceSupport", "GetDesc1",
];

pub const DXGI_ADAPTER2: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "EnumOutputs", "GetDesc", "CheckInterfaceSupport", "GetDesc1", "GetDesc2",
];

pub const DXGI_DEVICE: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "GetAdapter", "CreateSurface", "QueryResourceResidency", "SetGPUThreadPriority", "GetGPUThreadPriority",
];

pub const DXGI_DEVICE1: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "GetAdapter", "CreateSurface", "QueryResourceResidency", "SetGPUThreadPriority", "GetGPUThreadPriority",
    "SetMaximumFrameLatency", "GetMaximumFrameLatency",
];

pub const DXGI_DEVICE2: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "GetAdapter", "CreateSurface", "QueryResourceResidency", "SetGPUThreadPriority", "GetGPUThreadPriority",
    "SetMaximumFrameLatency", "GetMaximumFrameLatency", "OfferResources", "ReclaimResources", "EnqueueSetEvent",
];

pub const DXGI_INFO_QUEUE: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetMessageCountLimit", "ClearStoredMessages", "GetMessage",
    "GetNumStoredMessagesAllowedByRetrievalFilters", "GetNumStoredMessages", "GetNumMessagesDiscardedByMessageCountLimit", "GetMessageCountLimit", "GetNumMessagesAllowedByStorageFilter", "GetNumMessagesDeniedByStorageFilter",
    "AddStorageFilterEntries", "GetStorageFilter", "ClearStorageFilter", "PushEmptyStorageFilter", "PushDenyAllStorageFilter", "PushCopyOfStorageFilter",
    "PushStorageFilter", "PopStorageFilter", "GetStorageFilterStackSize", "AddRetrievalFilterEntries", "GetRetrievalFilter", "ClearRetrievalFilter",
    "PushEmptyRetrievalFilter", "PushDenyAllRetrievalFilter", "PushCopyOfRetrievalFilter", "PushRetrievalFilter", "PopRetrievalFilter", "GetRetrievalFilterStackSize",
    "AddMessage", "AddApplicationMessage", "SetBreakOnCategory", "SetBreakOnSeverity", "SetBreakOnID", "GetBreakOnCategory",
    "GetBreakOnSeverity", "GetBreakOnID", "SetMuteDebugOutput", "GetMuteDebugOutput",
];

pub const DXGI_INFO_QUEUE1: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetMessageCountLimit", "ClearStoredMessages", "GetMessage",
    "GetNumStoredMessagesAllowedByRetrievalFilters", "GetNumStoredMessages", "GetNumMessagesDiscardedByMessageCountLimit", "GetMessageCountLimit", "GetNumMessagesAllowedByStorageFilter", "GetNumMessagesDeniedByStorageFilter",
    "AddStorageFilterEntries", "GetStorageFilter", "ClearStorageFilter", "PushEmptyStorageFilter", "PushDenyAllStorageFilter", "PushCopyOfStorageFilter",
    "PushStorageFilter", "PopStorageFilter", "GetStorageFilterStackSize", "AddRetrievalFilterEntries", "GetRetrievalFilter", "ClearRetrievalFilter",
    "PushEmptyRetrievalFilter", "PushDenyAllRetrievalFilter", "PushCopyOfRetrievalFilter", "PushRetrievalFilter", "PopRetrievalFilter", "GetRetrievalFilterStackSize",
    "AddMessage", "AddApplicationMessage", "SetBreakOnCategory", "SetBreakOnSeverity", "SetBreakOnID", "GetBreakOnCategory",
    "GetBreakOnSeverity", "GetBreakOnID", "SetMuteDebugOutput", "GetMuteDebugOutput", "RegisterMessageCallback", "UnregisterMessageCallback",
];

pub const DXGI_OUTPUT: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "SetPrivateData", "SetPrivateDataInterface", "GetPrivateData",
    "GetParent", "GetDesc", "GetDisplayModeList", "FindClosestMatchingMode", "WaitForVBlank", "TakeOwnership",
    "ReleaseOwnership", "GetGammaControlCapabilities", "SetGammaControl", "GetGammaControl", "SetDisplaySurface", "GetDisplaySurfaceData",
    "GetFrameStatistics", "GetRefreshRate", "GetAspectRatio", "GetDisplayModeListX",
];

pub const D3D10_BLOB: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetBufferPointer", "GetBufferSize",
];

pub const D3D12_OBJECT: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName",
];

pub const D3D12_DEVICE_CHILD: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice",
];

pub const D3D12_SHADER_CACHE_SESSION: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "FindValue", "GetDesc", "SetDeleteOnDestroy", "StoreValue",
];

pub const D3D12_ROOT_SIGNATURE: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetComputeDescriptorX",
];

pub const D3D12_ROOT_SIGNATURE_DESERIALIZER: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetRootSignature",
];

pub const D3D12_VERSIONED_ROOT_SIGNATURE_DESERIALIZER: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetRootSignatureDescAtVersion", "GetUnconvertedRootSignatureDesc",
];

pub const D3D12_PAGEABLE: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice",
];

pub const D3D12_HEAP: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetDesc",
];

pub const D3D12_RESOURCE: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "Map", "Unmap", "GetDesc", "GetGPUVirtualAddress",
    "WriteToSubresource", "ReadFromSubresource", "GetHeapProperties", "GetPlacementDescX", "GetValidationFlagsX", "SetValidationFlagsX",
];

pub const D3D12_COMMAND_ALLOCATOR: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "Reset", "SetAllocatorCallbackX",
];

pub const D3D12_FENCE: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetCompletedValue", "SetEventOnCompletion", "Signal",
];

pub const D3D12_FENCE1: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetCompletedValue", "SetEventOnCompletion", "Signal", "GetCreationFlags",
    "GetGpuAddressX",
];

pub const D3D12_PIPELINE_STATE: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetCachedBlob", "GetGraphicsDesc", "GetComputeDesc", "GetInformationX",
    "SetOptionX", "PatchShadersX",
];

pub const D3D12_DESCRIPTOR_HEAP: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetDesc", "GetCPUDescriptorHandleForHeapStart", "GetGPUDescriptorHandleForHeapStart", "GetSamplerBorderColorTableX",
];

pub const D3D12_QUERY_HEAP: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice",
];

pub const D3D12_COMMAND_SIGNATURE: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice",
];

pub const D3D12_COMMAND_LIST: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType",
];

pub const D3D12_GRAPHICS_COMMAND_LIST: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType", "Close", "Reset", "ClearState",
    "DrawInstanced", "DrawIndexedInstanced", "Dispatch", "CopyBufferRegion", "CopyTextureRegion", "CopyResource",
    "CopyTiles", "ResolveSubresource", "IASetPrimitiveTopology", "RSSetViewports", "RSSetScissorRects", "OMSetBlendFactor",
    "OMSetStencilRef", "SetPipelineState", "ResourceBarrier", "ExecuteBundle", "BeginQuery", "EndQuery",
    "ResolveQueryData", "SetPredication", "SetDescriptorHeaps", "SetComputeRootSignature", "SetGraphicsRootSignature", "SetComputeRootDescriptorTable",
    "SetGraphicsRootDescriptorTable", "SetComputeRoot32BitConstant", "SetGraphicsRoot32BitConstant", "SetComputeRoot32BitConstants", "SetGraphicsRoot32BitConstants", "SetComputeRootConstantBufferView",
    "SetGraphicsRootConstantBufferView", "SetComputeRootShaderResourceView", "SetGraphicsRootShaderResourceView", "SetComputeRootUnorderedAccessView", "SetGraphicsRootUnorderedAccessView", "IASetIndexBuffer",
    "IASetVertexBuffers", "SOSetTargets", "OMSetRenderTargets", "ClearDepthStencilView", "ClearRenderTargetView", "ClearUnorderedAccessViewUint",
    "ClearUnorderedAccessViewFloat", "DiscardResource", "SetMarker", "BeginEvent", "EndEvent", "InsertGpuMarker",
    "InsertTimingMarker", "ExecuteIndirect", "CopyMemoryToMemoryX", "FillMemoryWith32BitValueX", "FillMemoryWith64BitValueX", "FillMemoryWith128BitValueX",
    "SetOcclusionQueryControlX", "SetPerfectOcclusionQueriesX", "SetHiStencilControlX", "FlushPipelineX", "OMSetDepthBoundsX", "Write32BitValueBottomOfPipeX",
    "Write64BitValueBottomOfPipeX", "Wait32BitValueX", "Wait64BitValueX", "SetPixelShaderDepthForceZOrderX", "ExecuteIndirectBundleX", "SetupOrderedAppendCounterX",
    "WriteGDSX", "ReadGDSX", "DispatchX", "SetHiStencilStateX", "RSSetMSAAParametersX", "DrawIndexedX",
    "NopX", "CopyTextureRegionX", "CopyResourceX", "Deprecated_SetPredicationBufferX", "Deprecated_AdvancePredicationX", "ExecuteCommandListsX",
    "Write32BitValueTopOfPipeX", "Write64BitValueTopOfPipeX", "Write32BitValueBottomOfShaderX", "GetExecutionCommandSizeX", "CloseBundleX", "KickoffX",
    "RSSetDepthBiasX", "SetGraphicsShaderLimitsX", "SetComputeShaderLimitsX", "SetResourceCompressionStateX", "DispatchMeshX", "DriverHintX",
    "StartCountersX", "SampleCountersX", "StopCountersX", "SetDeferredPrimitiveBatchBinningX", "DeferredPrimitiveBreakBatchX",
];

pub const D3D12_DMA_COMMAND_LIST: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType", "Close", "Reset", "CopyBufferRegion",
    "CopyTextureRegion", "CopyResource", "CopyTiles", "ResourceBarrier", "BeginQuery", "EndQuery",
    "ResolveQueryData", "SetMarker", "BeginEvent", "EndEvent", "InsertGpuMarker", "InsertTimingMarker",
    "CopyMemoryToMemoryX", "FillMemoryWith32BitValueX", "Write64BitValueBottomOfPipeX", "Wait64BitValueX", "CopyLastErrorCodeToMemoryX", "LZDecompressMemoryX",
    "LZCompressMemoryX", "JPEGDecodeMemoryX", "EnqueueDwordsX", "KickoffX",
];

pub const D3D12_GRAPHICS_COMMAND_LIST1: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType", "Close", "Reset", "ClearState",
    "DrawInstanced", "DrawIndexedInstanced", "Dispatch", "CopyBufferRegion", "CopyTextureRegion", "CopyResource",
    "CopyTiles", "ResolveSubresource", "IASetPrimitiveTopology", "RSSetViewports", "RSSetScissorRects", "OMSetBlendFactor",
    "OMSetStencilRef", "SetPipelineState", "ResourceBarrier", "ExecuteBundle", "BeginQuery", "EndQuery",
    "ResolveQueryData", "SetPredication", "SetDescriptorHeaps", "SetComputeRootSignature", "SetGraphicsRootSignature", "SetComputeRootDescriptorTable",
    "SetGraphicsRootDescriptorTable", "SetComputeRoot32BitConstant", "SetGraphicsRoot32BitConstant", "SetComputeRoot32BitConstants", "SetGraphicsRoot32BitConstants", "SetComputeRootConstantBufferView",
    "SetGraphicsRootConstantBufferView", "SetComputeRootShaderResourceView", "SetGraphicsRootShaderResourceView", "SetComputeRootUnorderedAccessView", "SetGraphicsRootUnorderedAccessView", "IASetIndexBuffer",
    "IASetVertexBuffers", "SOSetTargets", "OMSetRenderTargets", "ClearDepthStencilView", "ClearRenderTargetView", "ClearUnorderedAccessViewUint",
    "ClearUnorderedAccessViewFloat", "DiscardResource", "SetMarker", "BeginEvent", "EndEvent", "InsertGpuMarker",
    "InsertTimingMarker", "ExecuteIndirect", "CopyMemoryToMemoryX", "FillMemoryWith32BitValueX", "FillMemoryWith64BitValueX", "FillMemoryWith128BitValueX",
    "SetOcclusionQueryControlX", "SetPerfectOcclusionQueriesX", "SetHiStencilControlX", "FlushPipelineX", "OMSetDepthBoundsX", "Write32BitValueBottomOfPipeX",
    "Write64BitValueBottomOfPipeX", "Wait32BitValueX", "Wait64BitValueX", "SetPixelShaderDepthForceZOrderX", "ExecuteIndirectBundleX", "SetupOrderedAppendCounterX",
    "WriteGDSX", "ReadGDSX", "DispatchX", "SetHiStencilStateX", "RSSetMSAAParametersX", "DrawIndexedX",
    "NopX", "CopyTextureRegionX", "CopyResourceX", "Deprecated_SetPredicationBufferX", "Deprecated_AdvancePredicationX", "ExecuteCommandListsX",
    "Write32BitValueTopOfPipeX", "Write64BitValueTopOfPipeX", "Write32BitValueBottomOfShaderX", "GetExecutionCommandSizeX", "CloseBundleX", "KickoffX",
    "RSSetDepthBiasX", "SetGraphicsShaderLimitsX", "SetComputeShaderLimitsX", "SetResourceCompressionStateX", "DispatchMeshX", "DriverHintX",
    "StartCountersX", "SampleCountersX", "StopCountersX", "SetDeferredPrimitiveBatchBinningX", "DeferredPrimitiveBreakBatchX", "AtomicCopyBufferUINT",
    "AtomicCopyBufferUINT64", "OMSetDepthBounds", "SetSamplePositions", "ResolveSubresourceRegion", "SetViewInstanceMask",
];

pub const D3D12_GRAPHICS_COMMAND_LIST2: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType", "Close", "Reset", "ClearState",
    "DrawInstanced", "DrawIndexedInstanced", "Dispatch", "CopyBufferRegion", "CopyTextureRegion", "CopyResource",
    "CopyTiles", "ResolveSubresource", "IASetPrimitiveTopology", "RSSetViewports", "RSSetScissorRects", "OMSetBlendFactor",
    "OMSetStencilRef", "SetPipelineState", "ResourceBarrier", "ExecuteBundle", "BeginQuery", "EndQuery",
    "ResolveQueryData", "SetPredication", "SetDescriptorHeaps", "SetComputeRootSignature", "SetGraphicsRootSignature", "SetComputeRootDescriptorTable",
    "SetGraphicsRootDescriptorTable", "SetComputeRoot32BitConstant", "SetGraphicsRoot32BitConstant", "SetComputeRoot32BitConstants", "SetGraphicsRoot32BitConstants", "SetComputeRootConstantBufferView",
    "SetGraphicsRootConstantBufferView", "SetComputeRootShaderResourceView", "SetGraphicsRootShaderResourceView", "SetComputeRootUnorderedAccessView", "SetGraphicsRootUnorderedAccessView", "IASetIndexBuffer",
    "IASetVertexBuffers", "SOSetTargets", "OMSetRenderTargets", "ClearDepthStencilView", "ClearRenderTargetView", "ClearUnorderedAccessViewUint",
    "ClearUnorderedAccessViewFloat", "DiscardResource", "SetMarker", "BeginEvent", "EndEvent", "InsertGpuMarker",
    "InsertTimingMarker", "ExecuteIndirect", "CopyMemoryToMemoryX", "FillMemoryWith32BitValueX", "FillMemoryWith64BitValueX", "FillMemoryWith128BitValueX",
    "SetOcclusionQueryControlX", "SetPerfectOcclusionQueriesX", "SetHiStencilControlX", "FlushPipelineX", "OMSetDepthBoundsX", "Write32BitValueBottomOfPipeX",
    "Write64BitValueBottomOfPipeX", "Wait32BitValueX", "Wait64BitValueX", "SetPixelShaderDepthForceZOrderX", "ExecuteIndirectBundleX", "SetupOrderedAppendCounterX",
    "WriteGDSX", "ReadGDSX", "DispatchX", "SetHiStencilStateX", "RSSetMSAAParametersX", "DrawIndexedX",
    "NopX", "CopyTextureRegionX", "CopyResourceX", "Deprecated_SetPredicationBufferX", "Deprecated_AdvancePredicationX", "ExecuteCommandListsX",
    "Write32BitValueTopOfPipeX", "Write64BitValueTopOfPipeX", "Write32BitValueBottomOfShaderX", "GetExecutionCommandSizeX", "CloseBundleX", "KickoffX",
    "RSSetDepthBiasX", "SetGraphicsShaderLimitsX", "SetComputeShaderLimitsX", "SetResourceCompressionStateX", "DispatchMeshX", "DriverHintX",
    "StartCountersX", "SampleCountersX", "StopCountersX", "SetDeferredPrimitiveBatchBinningX", "DeferredPrimitiveBreakBatchX", "AtomicCopyBufferUINT",
    "AtomicCopyBufferUINT64", "OMSetDepthBounds", "SetSamplePositions", "ResolveSubresourceRegion", "SetViewInstanceMask", "WriteBufferImmediate",
];

pub const D3D12_COMMAND_QUEUE: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "UpdateTileMappings", "CopyTileMappings", "ExecuteCommandLists", "SetMarker",
    "BeginEvent", "EndEvent", "InsertGpuMarker", "InsertTimingMarker", "Signal", "Wait",
    "GetTimestampFrequency", "GetClockCalibration", "PIXGpuCaptureNextFrame", "PIXGpuBeginCapture", "PIXGpuEndCapture", "SuspendX",
    "ResumeX", "SignalX", "InvalidateGraphicsTLBX", "KickoffX", "GetDesc", "CopyPageMappingsX",
    "ClearPageMappingsX", "CopyPageMappingsBatchX", "PresentX", "SetHDRToneMapperX", "Signal2X", "ExecuteCommandLists2X",
    "EnableLiveDebuggingX", "WaitX",
];

pub const D3D12_DEVICE: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX",
];

pub const D3D12_DEVICE1: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority",
];

pub const D3D12_DEVICE2: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority", "CreatePipelineState",
];

pub const D3D12_DEVICE3: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority", "CreatePipelineState", "OpenExistingHeapFromAddress", "OpenExistingHeapFromFileMapping", "EnqueueMakeResident",
];

pub const D3D12_PROTECTED_SESSION: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetStatusFence", "GetSessionStatus",
];

pub const D3D12_PROTECTED_RESOURCE_SESSION: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetStatusFence", "GetSessionStatus", "GetDesc",
];

pub const D3D12_PROTECTED_RESOURCE_SESSION1: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetStatusFence", "GetSessionStatus", "GetDesc", "GetDesc1",
];

pub const D3D12_DEVICE4: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority", "CreatePipelineState", "OpenExistingHeapFromAddress", "OpenExistingHeapFromFileMapping", "EnqueueMakeResident",
    "CreateCommandList1", "CreateProtectedResourceSession", "CreateCommittedResource1", "CreateHeap1", "CreateReservedResource1", "GetResourceAllocationInfo1",
];

pub const D3D12_LIFETIME_OWNER: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "LifetimeStateUpdated",
];

pub const D3D12_SWAP_CHAIN_ASSISTANT: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetLUID", "GetSwapChainObject", "GetCurrentResourceAndCommandQueue",
    "InsertImplicitSync",
];

pub const D3D12_LIFETIME_TRACKER: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "DestroyOwnedObject",
];

pub const D3D12_STATE_OBJECT: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetPipelineStateX",
];

pub const D3D12_STATE_OBJECT_PROPERTIES: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetShaderIdentifier", "GetShaderStackSize", "GetPipelineStackSize",
    "SetPipelineStackSize", "GetInformationX",
];

pub const D3D12_DEVICE5: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority", "CreatePipelineState", "OpenExistingHeapFromAddress", "OpenExistingHeapFromFileMapping", "EnqueueMakeResident",
    "CreateCommandList1", "CreateProtectedResourceSession", "CreateCommittedResource1", "CreateHeap1", "CreateReservedResource1", "GetResourceAllocationInfo1",
    "CreateLifetimeTracker", "RemoveDevice", "EnumerateMetaCommands", "EnumerateMetaCommandParameters", "CreateMetaCommand", "CreateStateObject",
    "GetRaytracingAccelerationStructurePrebuildInfo", "CheckDriverMatchingIdentifier", "StoreDXRStateObjectDescX_DeprecatedUnused",
];

pub const D3D12_DEVICE6: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority", "CreatePipelineState", "OpenExistingHeapFromAddress", "OpenExistingHeapFromFileMapping", "EnqueueMakeResident",
    "CreateCommandList1", "CreateProtectedResourceSession", "CreateCommittedResource1", "CreateHeap1", "CreateReservedResource1", "GetResourceAllocationInfo1",
    "CreateLifetimeTracker", "RemoveDevice", "EnumerateMetaCommands", "EnumerateMetaCommandParameters", "CreateMetaCommand", "CreateStateObject",
    "GetRaytracingAccelerationStructurePrebuildInfo", "CheckDriverMatchingIdentifier", "StoreDXRStateObjectDescX_DeprecatedUnused", "SetBackgroundProcessingMode",
];

pub const D3D12_DEVICE7: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority", "CreatePipelineState", "OpenExistingHeapFromAddress", "OpenExistingHeapFromFileMapping", "EnqueueMakeResident",
    "CreateCommandList1", "CreateProtectedResourceSession", "CreateCommittedResource1", "CreateHeap1", "CreateReservedResource1", "GetResourceAllocationInfo1",
    "CreateLifetimeTracker", "RemoveDevice", "EnumerateMetaCommands", "EnumerateMetaCommandParameters", "CreateMetaCommand", "CreateStateObject",
    "GetRaytracingAccelerationStructurePrebuildInfo", "CheckDriverMatchingIdentifier", "StoreDXRStateObjectDescX_DeprecatedUnused", "SetBackgroundProcessingMode", "AddToStateObject", "CreateProtectedResourceSession1",
];

pub const D3D12_DEVICE8: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority", "CreatePipelineState", "OpenExistingHeapFromAddress", "OpenExistingHeapFromFileMapping", "EnqueueMakeResident",
    "CreateCommandList1", "CreateProtectedResourceSession", "CreateCommittedResource1", "CreateHeap1", "CreateReservedResource1", "GetResourceAllocationInfo1",
    "CreateLifetimeTracker", "RemoveDevice", "EnumerateMetaCommands", "EnumerateMetaCommandParameters", "CreateMetaCommand", "CreateStateObject",
    "GetRaytracingAccelerationStructurePrebuildInfo", "CheckDriverMatchingIdentifier", "StoreDXRStateObjectDescX_DeprecatedUnused", "SetBackgroundProcessingMode", "AddToStateObject", "CreateProtectedResourceSession1",
    "GetResourceAllocationInfo2", "CreateCommittedResource2", "CreatePlacedResource1", "CreateSamplerFeedbackUnorderedAccessViewX", "GetCopyableFootprints1", "CreateMinMipShaderResourceViewX",
    "SerializeStateObjectX", "DeserializeStateObjectX", "GetRaytracingAccelerationStructurePrebuildInfoX", "GetShaderResourceViewPRTLODIndexX", "SetShaderResourceViewPRTLODIndexX", "AddBlobToGpuHangDumpX",
    "RegisterPagePool2X", "SetShaderRecompileCallbackX", "SetCompileTimeShaderPdbPathX", "XboxReserved1",
];

pub const D3D12_DEVICE9: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority", "CreatePipelineState", "OpenExistingHeapFromAddress", "OpenExistingHeapFromFileMapping", "EnqueueMakeResident",
    "CreateCommandList1", "CreateProtectedResourceSession", "CreateCommittedResource1", "CreateHeap1", "CreateReservedResource1", "GetResourceAllocationInfo1",
    "CreateLifetimeTracker", "RemoveDevice", "EnumerateMetaCommands", "EnumerateMetaCommandParameters", "CreateMetaCommand", "CreateStateObject",
    "GetRaytracingAccelerationStructurePrebuildInfo", "CheckDriverMatchingIdentifier", "StoreDXRStateObjectDescX_DeprecatedUnused", "SetBackgroundProcessingMode", "AddToStateObject", "CreateProtectedResourceSession1",
    "GetResourceAllocationInfo2", "CreateCommittedResource2", "CreatePlacedResource1", "CreateSamplerFeedbackUnorderedAccessViewX", "GetCopyableFootprints1", "CreateMinMipShaderResourceViewX",
    "SerializeStateObjectX", "DeserializeStateObjectX", "GetRaytracingAccelerationStructurePrebuildInfoX", "GetShaderResourceViewPRTLODIndexX", "SetShaderResourceViewPRTLODIndexX", "AddBlobToGpuHangDumpX",
    "RegisterPagePool2X", "SetShaderRecompileCallbackX", "SetCompileTimeShaderPdbPathX", "XboxReserved1", "CreateCommandQueue1", "CreateShaderCacheSession",
    "ShaderCacheControl",
];

pub const D3D12_DEVICE10: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority", "CreatePipelineState", "OpenExistingHeapFromAddress", "OpenExistingHeapFromFileMapping", "EnqueueMakeResident",
    "CreateCommandList1", "CreateProtectedResourceSession", "CreateCommittedResource1", "CreateHeap1", "CreateReservedResource1", "GetResourceAllocationInfo1",
    "CreateLifetimeTracker", "RemoveDevice", "EnumerateMetaCommands", "EnumerateMetaCommandParameters", "CreateMetaCommand", "CreateStateObject",
    "GetRaytracingAccelerationStructurePrebuildInfo", "CheckDriverMatchingIdentifier", "StoreDXRStateObjectDescX_DeprecatedUnused", "SetBackgroundProcessingMode", "AddToStateObject", "CreateProtectedResourceSession1",
    "GetResourceAllocationInfo2", "CreateCommittedResource2", "CreatePlacedResource1", "CreateSamplerFeedbackUnorderedAccessViewX", "GetCopyableFootprints1", "CreateMinMipShaderResourceViewX",
    "SerializeStateObjectX", "DeserializeStateObjectX", "GetRaytracingAccelerationStructurePrebuildInfoX", "GetShaderResourceViewPRTLODIndexX", "SetShaderResourceViewPRTLODIndexX", "AddBlobToGpuHangDumpX",
    "RegisterPagePool2X", "SetShaderRecompileCallbackX", "SetCompileTimeShaderPdbPathX", "XboxReserved1", "CreateCommandQueue1", "CreateShaderCacheSession",
    "ShaderCacheControl", "CreateCommittedResource3", "CreatePlacedResource2", "CreateReservedResource2",
];

pub const D3D12_DEVICE11: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetNodeCount", "CreateCommandQueue", "CreateCommandAllocator", "CreateGraphicsPipelineState", "CreateComputePipelineState",
    "CreateCommandList", "CheckFeatureSupport", "CreateDescriptorHeap", "GetDescriptorHandleIncrementSize", "CreateRootSignature", "CreateConstantBufferView",
    "CreateShaderResourceView", "CreateUnorderedAccessView", "CreateRenderTargetView", "CreateDepthStencilView", "CreateSampler", "CopyDescriptors",
    "CopyDescriptorsSimple", "GetResourceAllocationInfo", "GetCustomHeapProperties", "CreateCommittedResource", "CreateHeap", "CreatePlacedResource",
    "CreateReservedResource", "CreateSharedHandle", "OpenSharedHandle", "OpenSharedHandleByName", "MakeResident", "Evict",
    "CreateFence", "GetDeviceRemovedReason", "GetCopyableFootprints", "CreateQueryHeap", "SetStablePowerState", "CreateCommandSignature",
    "GetResourceTiling", "GetAdapterLuid", "CreatePlacedResourceX", "CreateComponentPlacedResourceX", "CreatePlacedShaderResourceViewX", "CreatePlacedUnorderedAccessViewX",
    "CreateCommandQueueX", "SetDriverHintX", "SetHangCallbacksX", "ReportGpuHangX", "SetDebugFlagsX", "GetDebugFlagsX",
    "SetDebugCallbackX", "CreateDerivedGraphicsPipelineStateX", "SerializeGraphicsPipelineStateX", "DeserializeGraphicsPipelineStateX", "EnableManualGraphicsTLBInvalidationX", "GetDefaultMSAAParametersX",
    "CreateGraphicsPipelineStateX", "CreateSamplerX", "CreateComputePipelineStateX", "CreateDerivedComputePipelineStateX", "RegisterCustomFenceLocationX", "UnregisterCustomFenceLocationX",
    "SerializeComputePipelineStateX", "DeserializeComputePipelineStateX", "GetGpuHardwareConfigurationX", "SetDebugErrorFilterX", "CreatePlacedRawShaderResourceViewX", "CreatePlacedRawUnorderedAccessViewX",
    "SetGpuMemoryPriorityX", "CreateCommandListX", "RegisterPagePoolX", "UnregisterPagePoolX", "CreateCommittedResourceX", "CreateComponentPlacedResourceX1",
    "SetFrameIntervalX", "ScheduleFrameEventX", "WaitFrameEventX", "GetFrameStatisticsX", "CreateCounterSetX", "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion", "SetResidencyPriority", "CreatePipelineState", "OpenExistingHeapFromAddress", "OpenExistingHeapFromFileMapping", "EnqueueMakeResident",
    "CreateCommandList1", "CreateProtectedResourceSession", "CreateCommittedResource1", "CreateHeap1", "CreateReservedResource1", "GetResourceAllocationInfo1",
    "CreateLifetimeTracker", "RemoveDevice", "EnumerateMetaCommands", "EnumerateMetaCommandParameters", "CreateMetaCommand", "CreateStateObject",
    "GetRaytracingAccelerationStructurePrebuildInfo", "CheckDriverMatchingIdentifier", "StoreDXRStateObjectDescX_DeprecatedUnused", "SetBackgroundProcessingMode", "AddToStateObject", "CreateProtectedResourceSession1",
    "GetResourceAllocationInfo2", "CreateCommittedResource2", "CreatePlacedResource1", "CreateSamplerFeedbackUnorderedAccessViewX", "GetCopyableFootprints1", "CreateMinMipShaderResourceViewX",
    "SerializeStateObjectX", "DeserializeStateObjectX", "GetRaytracingAccelerationStructurePrebuildInfoX", "GetShaderResourceViewPRTLODIndexX", "SetShaderResourceViewPRTLODIndexX", "AddBlobToGpuHangDumpX",
    "RegisterPagePool2X", "SetShaderRecompileCallbackX", "SetCompileTimeShaderPdbPathX", "XboxReserved1", "CreateCommandQueue1", "CreateShaderCacheSession",
    "ShaderCacheControl", "CreateCommittedResource3", "CreatePlacedResource2", "CreateReservedResource2", "CreateSampler2", "EnableLiveDebuggingX",
    "ReportGpuHaltX", "CreatePlacedResourceX1", "CreateComponentPlacedResourceX2", "IsLiveDebugServerActiveX", "RehydrateRaytracingAccelerationStructureX", "ValidateAccelerationStructureBuildDescCrc32X",
    "QueryBVHStatsCPUX",
];

pub const D3D12_DEVICE_REMOVED_EXTENDED_DATA: &[&str] = &[
    "GetAutoBreadcrumbsOutput", "GetPageFaultAllocationOutput",
];

pub const D3D12_DEVICE_REMOVED_EXTENDED_DATA1: &[&str] = &[
    "GetAutoBreadcrumbsOutput", "GetPageFaultAllocationOutput", "GetAutoBreadcrumbsOutput1", "GetPageFaultAllocationOutput1",
];

pub const D3D12_DEVICE_REMOVED_EXTENDED_DATA2: &[&str] = &[
    "GetAutoBreadcrumbsOutput", "GetPageFaultAllocationOutput", "GetAutoBreadcrumbsOutput1", "GetPageFaultAllocationOutput1", "GetDeviceState", "GetPageFaultAllocationOutput2",
];

pub const D3D12_DEVICE_REMOVED_EXTENDED_DATA_SETTINGS: &[&str] = &[
    "SetAutoBreadcrumbsEnablement", "SetPageFaultEnablement", "SetWatsonDumpEnablement",
];

pub const D3D12_DEVICE_REMOVED_EXTENDED_DATA_SETTINGS1: &[&str] = &[
    "SetAutoBreadcrumbsEnablement", "SetPageFaultEnablement", "SetWatsonDumpEnablement", "SetBreadcrumbContextEnablement",
];

pub const D3D12_RESOURCE1: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "Map", "Unmap", "GetDesc", "GetGPUVirtualAddress",
    "WriteToSubresource", "ReadFromSubresource", "GetHeapProperties", "GetPlacementDescX", "GetValidationFlagsX", "SetValidationFlagsX",
    "GetProtectedResourceSession",
];

pub const D3D12_RESOURCE2: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "Map", "Unmap", "GetDesc", "GetGPUVirtualAddress",
    "WriteToSubresource", "ReadFromSubresource", "GetHeapProperties", "GetPlacementDescX", "GetValidationFlagsX", "SetValidationFlagsX",
    "GetProtectedResourceSession", "GetDesc1",
];

pub const D3D12_HEAP1: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetDesc", "GetProtectedResourceSession", "GetGpuAddressX",
];

pub const D3D12_GRAPHICS_COMMAND_LIST3: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType", "Close", "Reset", "ClearState",
    "DrawInstanced", "DrawIndexedInstanced", "Dispatch", "CopyBufferRegion", "CopyTextureRegion", "CopyResource",
    "CopyTiles", "ResolveSubresource", "IASetPrimitiveTopology", "RSSetViewports", "RSSetScissorRects", "OMSetBlendFactor",
    "OMSetStencilRef", "SetPipelineState", "ResourceBarrier", "ExecuteBundle", "BeginQuery", "EndQuery",
    "ResolveQueryData", "SetPredication", "SetDescriptorHeaps", "SetComputeRootSignature", "SetGraphicsRootSignature", "SetComputeRootDescriptorTable",
    "SetGraphicsRootDescriptorTable", "SetComputeRoot32BitConstant", "SetGraphicsRoot32BitConstant", "SetComputeRoot32BitConstants", "SetGraphicsRoot32BitConstants", "SetComputeRootConstantBufferView",
    "SetGraphicsRootConstantBufferView", "SetComputeRootShaderResourceView", "SetGraphicsRootShaderResourceView", "SetComputeRootUnorderedAccessView", "SetGraphicsRootUnorderedAccessView", "IASetIndexBuffer",
    "IASetVertexBuffers", "SOSetTargets", "OMSetRenderTargets", "ClearDepthStencilView", "ClearRenderTargetView", "ClearUnorderedAccessViewUint",
    "ClearUnorderedAccessViewFloat", "DiscardResource", "SetMarker", "BeginEvent", "EndEvent", "InsertGpuMarker",
    "InsertTimingMarker", "ExecuteIndirect", "CopyMemoryToMemoryX", "FillMemoryWith32BitValueX", "FillMemoryWith64BitValueX", "FillMemoryWith128BitValueX",
    "SetOcclusionQueryControlX", "SetPerfectOcclusionQueriesX", "SetHiStencilControlX", "FlushPipelineX", "OMSetDepthBoundsX", "Write32BitValueBottomOfPipeX",
    "Write64BitValueBottomOfPipeX", "Wait32BitValueX", "Wait64BitValueX", "SetPixelShaderDepthForceZOrderX", "ExecuteIndirectBundleX", "SetupOrderedAppendCounterX",
    "WriteGDSX", "ReadGDSX", "DispatchX", "SetHiStencilStateX", "RSSetMSAAParametersX", "DrawIndexedX",
    "NopX", "CopyTextureRegionX", "CopyResourceX", "Deprecated_SetPredicationBufferX", "Deprecated_AdvancePredicationX", "ExecuteCommandListsX",
    "Write32BitValueTopOfPipeX", "Write64BitValueTopOfPipeX", "Write32BitValueBottomOfShaderX", "GetExecutionCommandSizeX", "CloseBundleX", "KickoffX",
    "RSSetDepthBiasX", "SetGraphicsShaderLimitsX", "SetComputeShaderLimitsX", "SetResourceCompressionStateX", "DispatchMeshX", "DriverHintX",
    "StartCountersX", "SampleCountersX", "StopCountersX", "SetDeferredPrimitiveBatchBinningX", "DeferredPrimitiveBreakBatchX", "AtomicCopyBufferUINT",
    "AtomicCopyBufferUINT64", "OMSetDepthBounds", "SetSamplePositions", "ResolveSubresourceRegion", "SetViewInstanceMask", "WriteBufferImmediate",
    "SetProtectedResourceSession",
];

pub const D3D12_META_COMMAND: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetRequiredParameterResourceSize",
];

pub const D3D12_GRAPHICS_COMMAND_LIST4: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType", "Close", "Reset", "ClearState",
    "DrawInstanced", "DrawIndexedInstanced", "Dispatch", "CopyBufferRegion", "CopyTextureRegion", "CopyResource",
    "CopyTiles", "ResolveSubresource", "IASetPrimitiveTopology", "RSSetViewports", "RSSetScissorRects", "OMSetBlendFactor",
    "OMSetStencilRef", "SetPipelineState", "ResourceBarrier", "ExecuteBundle", "BeginQuery", "EndQuery",
    "ResolveQueryData", "SetPredication", "SetDescriptorHeaps", "SetComputeRootSignature", "SetGraphicsRootSignature", "SetComputeRootDescriptorTable",
    "SetGraphicsRootDescriptorTable", "SetComputeRoot32BitConstant", "SetGraphicsRoot32BitConstant", "SetComputeRoot32BitConstants", "SetGraphicsRoot32BitConstants", "SetComputeRootConstantBufferView",
    "SetGraphicsRootConstantBufferView", "SetComputeRootShaderResourceView", "SetGraphicsRootShaderResourceView", "SetComputeRootUnorderedAccessView", "SetGraphicsRootUnorderedAccessView", "IASetIndexBuffer",
    "IASetVertexBuffers", "SOSetTargets", "OMSetRenderTargets", "ClearDepthStencilView", "ClearRenderTargetView", "ClearUnorderedAccessViewUint",
    "ClearUnorderedAccessViewFloat", "DiscardResource", "SetMarker", "BeginEvent", "EndEvent", "InsertGpuMarker",
    "InsertTimingMarker", "ExecuteIndirect", "CopyMemoryToMemoryX", "FillMemoryWith32BitValueX", "FillMemoryWith64BitValueX", "FillMemoryWith128BitValueX",
    "SetOcclusionQueryControlX", "SetPerfectOcclusionQueriesX", "SetHiStencilControlX", "FlushPipelineX", "OMSetDepthBoundsX", "Write32BitValueBottomOfPipeX",
    "Write64BitValueBottomOfPipeX", "Wait32BitValueX", "Wait64BitValueX", "SetPixelShaderDepthForceZOrderX", "ExecuteIndirectBundleX", "SetupOrderedAppendCounterX",
    "WriteGDSX", "ReadGDSX", "DispatchX", "SetHiStencilStateX", "RSSetMSAAParametersX", "DrawIndexedX",
    "NopX", "CopyTextureRegionX", "CopyResourceX", "Deprecated_SetPredicationBufferX", "Deprecated_AdvancePredicationX", "ExecuteCommandListsX",
    "Write32BitValueTopOfPipeX", "Write64BitValueTopOfPipeX", "Write32BitValueBottomOfShaderX", "GetExecutionCommandSizeX", "CloseBundleX", "KickoffX",
    "RSSetDepthBiasX", "SetGraphicsShaderLimitsX", "SetComputeShaderLimitsX", "SetResourceCompressionStateX", "DispatchMeshX", "DriverHintX",
    "StartCountersX", "SampleCountersX", "StopCountersX", "SetDeferredPrimitiveBatchBinningX", "DeferredPrimitiveBreakBatchX", "AtomicCopyBufferUINT",
    "AtomicCopyBufferUINT64", "OMSetDepthBounds", "SetSamplePositions", "ResolveSubresourceRegion", "SetViewInstanceMask", "WriteBufferImmediate",
    "SetProtectedResourceSession", "BeginRenderPass", "EndRenderPass", "InitializeMetaCommand", "ExecuteMetaCommand", "BuildRaytracingAccelerationStructure",
    "EmitRaytracingAccelerationStructurePostbuildInfo", "CopyRaytracingAccelerationStructure", "SetPipelineState1", "DispatchRays", "CpuValidateResultX", "BuildRaytracingAccelerationStructureFromCanonicalBVH",
];

pub const D3D12_GRAPHICS_COMMAND_LIST5: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType", "Close", "Reset", "ClearState",
    "DrawInstanced", "DrawIndexedInstanced", "Dispatch", "CopyBufferRegion", "CopyTextureRegion", "CopyResource",
    "CopyTiles", "ResolveSubresource", "IASetPrimitiveTopology", "RSSetViewports", "RSSetScissorRects", "OMSetBlendFactor",
    "OMSetStencilRef", "SetPipelineState", "ResourceBarrier", "ExecuteBundle", "BeginQuery", "EndQuery",
    "ResolveQueryData", "SetPredication", "SetDescriptorHeaps", "SetComputeRootSignature", "SetGraphicsRootSignature", "SetComputeRootDescriptorTable",
    "SetGraphicsRootDescriptorTable", "SetComputeRoot32BitConstant", "SetGraphicsRoot32BitConstant", "SetComputeRoot32BitConstants", "SetGraphicsRoot32BitConstants", "SetComputeRootConstantBufferView",
    "SetGraphicsRootConstantBufferView", "SetComputeRootShaderResourceView", "SetGraphicsRootShaderResourceView", "SetComputeRootUnorderedAccessView", "SetGraphicsRootUnorderedAccessView", "IASetIndexBuffer",
    "IASetVertexBuffers", "SOSetTargets", "OMSetRenderTargets", "ClearDepthStencilView", "ClearRenderTargetView", "ClearUnorderedAccessViewUint",
    "ClearUnorderedAccessViewFloat", "DiscardResource", "SetMarker", "BeginEvent", "EndEvent", "InsertGpuMarker",
    "InsertTimingMarker", "ExecuteIndirect", "CopyMemoryToMemoryX", "FillMemoryWith32BitValueX", "FillMemoryWith64BitValueX", "FillMemoryWith128BitValueX",
    "SetOcclusionQueryControlX", "SetPerfectOcclusionQueriesX", "SetHiStencilControlX", "FlushPipelineX", "OMSetDepthBoundsX", "Write32BitValueBottomOfPipeX",
    "Write64BitValueBottomOfPipeX", "Wait32BitValueX", "Wait64BitValueX", "SetPixelShaderDepthForceZOrderX", "ExecuteIndirectBundleX", "SetupOrderedAppendCounterX",
    "WriteGDSX", "ReadGDSX", "DispatchX", "SetHiStencilStateX", "RSSetMSAAParametersX", "DrawIndexedX",
    "NopX", "CopyTextureRegionX", "CopyResourceX", "Deprecated_SetPredicationBufferX", "Deprecated_AdvancePredicationX", "ExecuteCommandListsX",
    "Write32BitValueTopOfPipeX", "Write64BitValueTopOfPipeX", "Write32BitValueBottomOfShaderX", "GetExecutionCommandSizeX", "CloseBundleX", "KickoffX",
    "RSSetDepthBiasX", "SetGraphicsShaderLimitsX", "SetComputeShaderLimitsX", "SetResourceCompressionStateX", "DispatchMeshX", "DriverHintX",
    "StartCountersX", "SampleCountersX", "StopCountersX", "SetDeferredPrimitiveBatchBinningX", "DeferredPrimitiveBreakBatchX", "AtomicCopyBufferUINT",
    "AtomicCopyBufferUINT64", "OMSetDepthBounds", "SetSamplePositions", "ResolveSubresourceRegion", "SetViewInstanceMask", "WriteBufferImmediate",
    "SetProtectedResourceSession", "BeginRenderPass", "EndRenderPass", "InitializeMetaCommand", "ExecuteMetaCommand", "BuildRaytracingAccelerationStructure",
    "EmitRaytracingAccelerationStructurePostbuildInfo", "CopyRaytracingAccelerationStructure", "SetPipelineState1", "DispatchRays", "CpuValidateResultX", "BuildRaytracingAccelerationStructureFromCanonicalBVH",
    "RSSetShadingRate", "RSSetShadingRateImage", "RSSetShadingRateX",
];

pub const D3D12_GRAPHICS_COMMAND_LIST6: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType", "Close", "Reset", "ClearState",
    "DrawInstanced", "DrawIndexedInstanced", "Dispatch", "CopyBufferRegion", "CopyTextureRegion", "CopyResource",
    "CopyTiles", "ResolveSubresource", "IASetPrimitiveTopology", "RSSetViewports", "RSSetScissorRects", "OMSetBlendFactor",
    "OMSetStencilRef", "SetPipelineState", "ResourceBarrier", "ExecuteBundle", "BeginQuery", "EndQuery",
    "ResolveQueryData", "SetPredication", "SetDescriptorHeaps", "SetComputeRootSignature", "SetGraphicsRootSignature", "SetComputeRootDescriptorTable",
    "SetGraphicsRootDescriptorTable", "SetComputeRoot32BitConstant", "SetGraphicsRoot32BitConstant", "SetComputeRoot32BitConstants", "SetGraphicsRoot32BitConstants", "SetComputeRootConstantBufferView",
    "SetGraphicsRootConstantBufferView", "SetComputeRootShaderResourceView", "SetGraphicsRootShaderResourceView", "SetComputeRootUnorderedAccessView", "SetGraphicsRootUnorderedAccessView", "IASetIndexBuffer",
    "IASetVertexBuffers", "SOSetTargets", "OMSetRenderTargets", "ClearDepthStencilView", "ClearRenderTargetView", "ClearUnorderedAccessViewUint",
    "ClearUnorderedAccessViewFloat", "DiscardResource", "SetMarker", "BeginEvent", "EndEvent", "InsertGpuMarker",
    "InsertTimingMarker", "ExecuteIndirect", "CopyMemoryToMemoryX", "FillMemoryWith32BitValueX", "FillMemoryWith64BitValueX", "FillMemoryWith128BitValueX",
    "SetOcclusionQueryControlX", "SetPerfectOcclusionQueriesX", "SetHiStencilControlX", "FlushPipelineX", "OMSetDepthBoundsX", "Write32BitValueBottomOfPipeX",
    "Write64BitValueBottomOfPipeX", "Wait32BitValueX", "Wait64BitValueX", "SetPixelShaderDepthForceZOrderX", "ExecuteIndirectBundleX", "SetupOrderedAppendCounterX",
    "WriteGDSX", "ReadGDSX", "DispatchX", "SetHiStencilStateX", "RSSetMSAAParametersX", "DrawIndexedX",
    "NopX", "CopyTextureRegionX", "CopyResourceX", "Deprecated_SetPredicationBufferX", "Deprecated_AdvancePredicationX", "ExecuteCommandListsX",
    "Write32BitValueTopOfPipeX", "Write64BitValueTopOfPipeX", "Write32BitValueBottomOfShaderX", "GetExecutionCommandSizeX", "CloseBundleX", "KickoffX",
    "RSSetDepthBiasX", "SetGraphicsShaderLimitsX", "SetComputeShaderLimitsX", "SetResourceCompressionStateX", "DispatchMeshX", "DriverHintX",
    "StartCountersX", "SampleCountersX", "StopCountersX", "SetDeferredPrimitiveBatchBinningX", "DeferredPrimitiveBreakBatchX", "AtomicCopyBufferUINT",
    "AtomicCopyBufferUINT64", "OMSetDepthBounds", "SetSamplePositions", "ResolveSubresourceRegion", "SetViewInstanceMask", "WriteBufferImmediate",
    "SetProtectedResourceSession", "BeginRenderPass", "EndRenderPass", "InitializeMetaCommand", "ExecuteMetaCommand", "BuildRaytracingAccelerationStructure",
    "EmitRaytracingAccelerationStructurePostbuildInfo", "CopyRaytracingAccelerationStructure", "SetPipelineState1", "DispatchRays", "CpuValidateResultX", "BuildRaytracingAccelerationStructureFromCanonicalBVH",
    "RSSetShadingRate", "RSSetShadingRateImage", "RSSetShadingRateX", "DispatchMesh", "BuildRaytracingAccelerationStructureBatchedX", "SyncTopOfPipeX",
    "SyncBottomOfPipeX", "BuildRaytracingAccelerationStructureBatched2X", "DispatchRaysX", "PrefetchMemoryX", "PrefetchPipelineStateX", "Write32BitValueBottomOfPipe2X",
    "Write64BitValueBottomOfPipe2X", "ResetX", "ResourceBarrierX", "SetShaderScratchSpaceX", "OMSetSampleMaskX", "WritePRTLODStatisticsX",
    "EnableLiveDebuggingX", "SetComputeShaderLaunchParametersX",
];

pub const D3D12_GRAPHICS_COMMAND_LIST7: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType", "Close", "Reset", "ClearState",
    "DrawInstanced", "DrawIndexedInstanced", "Dispatch", "CopyBufferRegion", "CopyTextureRegion", "CopyResource",
    "CopyTiles", "ResolveSubresource", "IASetPrimitiveTopology", "RSSetViewports", "RSSetScissorRects", "OMSetBlendFactor",
    "OMSetStencilRef", "SetPipelineState", "ResourceBarrier", "ExecuteBundle", "BeginQuery", "EndQuery",
    "ResolveQueryData", "SetPredication", "SetDescriptorHeaps", "SetComputeRootSignature", "SetGraphicsRootSignature", "SetComputeRootDescriptorTable",
    "SetGraphicsRootDescriptorTable", "SetComputeRoot32BitConstant", "SetGraphicsRoot32BitConstant", "SetComputeRoot32BitConstants", "SetGraphicsRoot32BitConstants", "SetComputeRootConstantBufferView",
    "SetGraphicsRootConstantBufferView", "SetComputeRootShaderResourceView", "SetGraphicsRootShaderResourceView", "SetComputeRootUnorderedAccessView", "SetGraphicsRootUnorderedAccessView", "IASetIndexBuffer",
    "IASetVertexBuffers", "SOSetTargets", "OMSetRenderTargets", "ClearDepthStencilView", "ClearRenderTargetView", "ClearUnorderedAccessViewUint",
    "ClearUnorderedAccessViewFloat", "DiscardResource", "SetMarker", "BeginEvent", "EndEvent", "InsertGpuMarker",
    "InsertTimingMarker", "ExecuteIndirect", "CopyMemoryToMemoryX", "FillMemoryWith32BitValueX", "FillMemoryWith64BitValueX", "FillMemoryWith128BitValueX",
    "SetOcclusionQueryControlX", "SetPerfectOcclusionQueriesX", "SetHiStencilControlX", "FlushPipelineX", "OMSetDepthBoundsX", "Write32BitValueBottomOfPipeX",
    "Write64BitValueBottomOfPipeX", "Wait32BitValueX", "Wait64BitValueX", "SetPixelShaderDepthForceZOrderX", "ExecuteIndirectBundleX", "SetupOrderedAppendCounterX",
    "WriteGDSX", "ReadGDSX", "DispatchX", "SetHiStencilStateX", "RSSetMSAAParametersX", "DrawIndexedX",
    "NopX", "CopyTextureRegionX", "CopyResourceX", "Deprecated_SetPredicationBufferX", "Deprecated_AdvancePredicationX", "ExecuteCommandListsX",
    "Write32BitValueTopOfPipeX", "Write64BitValueTopOfPipeX", "Write32BitValueBottomOfShaderX", "GetExecutionCommandSizeX", "CloseBundleX", "KickoffX",
    "RSSetDepthBiasX", "SetGraphicsShaderLimitsX", "SetComputeShaderLimitsX", "SetResourceCompressionStateX", "DispatchMeshX", "DriverHintX",
    "StartCountersX", "SampleCountersX", "StopCountersX", "SetDeferredPrimitiveBatchBinningX", "DeferredPrimitiveBreakBatchX", "AtomicCopyBufferUINT",
    "AtomicCopyBufferUINT64", "OMSetDepthBounds", "SetSamplePositions", "ResolveSubresourceRegion", "SetViewInstanceMask", "WriteBufferImmediate",
    "SetProtectedResourceSession", "BeginRenderPass", "EndRenderPass", "InitializeMetaCommand", "ExecuteMetaCommand", "BuildRaytracingAccelerationStructure",
    "EmitRaytracingAccelerationStructurePostbuildInfo", "CopyRaytracingAccelerationStructure", "SetPipelineState1", "DispatchRays", "CpuValidateResultX", "BuildRaytracingAccelerationStructureFromCanonicalBVH",
    "RSSetShadingRate", "RSSetShadingRateImage", "RSSetShadingRateX", "DispatchMesh", "BuildRaytracingAccelerationStructureBatchedX", "SyncTopOfPipeX",
    "SyncBottomOfPipeX", "BuildRaytracingAccelerationStructureBatched2X", "DispatchRaysX", "PrefetchMemoryX", "PrefetchPipelineStateX", "Write32BitValueBottomOfPipe2X",
    "Write64BitValueBottomOfPipe2X", "ResetX", "ResourceBarrierX", "SetShaderScratchSpaceX", "OMSetSampleMaskX", "WritePRTLODStatisticsX",
    "EnableLiveDebuggingX", "SetComputeShaderLaunchParametersX", "Barrier",
];

pub const D3D12_GRAPHICS_COMMAND_LIST8: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetType", "Close", "Reset", "ClearState",
    "DrawInstanced", "DrawIndexedInstanced", "Dispatch", "CopyBufferRegion", "CopyTextureRegion", "CopyResource",
    "CopyTiles", "ResolveSubresource", "IASetPrimitiveTopology", "RSSetViewports", "RSSetScissorRects", "OMSetBlendFactor",
    "OMSetStencilRef", "SetPipelineState", "ResourceBarrier", "ExecuteBundle", "BeginQuery", "EndQuery",
    "ResolveQueryData", "SetPredication", "SetDescriptorHeaps", "SetComputeRootSignature", "SetGraphicsRootSignature", "SetComputeRootDescriptorTable",
    "SetGraphicsRootDescriptorTable", "SetComputeRoot32BitConstant", "SetGraphicsRoot32BitConstant", "SetComputeRoot32BitConstants", "SetGraphicsRoot32BitConstants", "SetComputeRootConstantBufferView",
    "SetGraphicsRootConstantBufferView", "SetComputeRootShaderResourceView", "SetGraphicsRootShaderResourceView", "SetComputeRootUnorderedAccessView", "SetGraphicsRootUnorderedAccessView", "IASetIndexBuffer",
    "IASetVertexBuffers", "SOSetTargets", "OMSetRenderTargets", "ClearDepthStencilView", "ClearRenderTargetView", "ClearUnorderedAccessViewUint",
    "ClearUnorderedAccessViewFloat", "DiscardResource", "SetMarker", "BeginEvent", "EndEvent", "InsertGpuMarker",
    "InsertTimingMarker", "ExecuteIndirect", "CopyMemoryToMemoryX", "FillMemoryWith32BitValueX", "FillMemoryWith64BitValueX", "FillMemoryWith128BitValueX",
    "SetOcclusionQueryControlX", "SetPerfectOcclusionQueriesX", "SetHiStencilControlX", "FlushPipelineX", "OMSetDepthBoundsX", "Write32BitValueBottomOfPipeX",
    "Write64BitValueBottomOfPipeX", "Wait32BitValueX", "Wait64BitValueX", "SetPixelShaderDepthForceZOrderX", "ExecuteIndirectBundleX", "SetupOrderedAppendCounterX",
    "WriteGDSX", "ReadGDSX", "DispatchX", "SetHiStencilStateX", "RSSetMSAAParametersX", "DrawIndexedX",
    "NopX", "CopyTextureRegionX", "CopyResourceX", "Deprecated_SetPredicationBufferX", "Deprecated_AdvancePredicationX", "ExecuteCommandListsX",
    "Write32BitValueTopOfPipeX", "Write64BitValueTopOfPipeX", "Write32BitValueBottomOfShaderX", "GetExecutionCommandSizeX", "CloseBundleX", "KickoffX",
    "RSSetDepthBiasX", "SetGraphicsShaderLimitsX", "SetComputeShaderLimitsX", "SetResourceCompressionStateX", "DispatchMeshX", "DriverHintX",
    "StartCountersX", "SampleCountersX", "StopCountersX", "SetDeferredPrimitiveBatchBinningX", "DeferredPrimitiveBreakBatchX", "AtomicCopyBufferUINT",
    "AtomicCopyBufferUINT64", "OMSetDepthBounds", "SetSamplePositions", "ResolveSubresourceRegion", "SetViewInstanceMask", "WriteBufferImmediate",
    "SetProtectedResourceSession", "BeginRenderPass", "EndRenderPass", "InitializeMetaCommand", "ExecuteMetaCommand", "BuildRaytracingAccelerationStructure",
    "EmitRaytracingAccelerationStructurePostbuildInfo", "CopyRaytracingAccelerationStructure", "SetPipelineState1", "DispatchRays", "CpuValidateResultX", "BuildRaytracingAccelerationStructureFromCanonicalBVH",
    "RSSetShadingRate", "RSSetShadingRateImage", "RSSetShadingRateX", "DispatchMesh", "BuildRaytracingAccelerationStructureBatchedX", "SyncTopOfPipeX",
    "SyncBottomOfPipeX", "BuildRaytracingAccelerationStructureBatched2X", "DispatchRaysX", "PrefetchMemoryX", "PrefetchPipelineStateX", "Write32BitValueBottomOfPipe2X",
    "Write64BitValueBottomOfPipe2X", "ResetX", "ResourceBarrierX", "SetShaderScratchSpaceX", "OMSetSampleMaskX", "WritePRTLODStatisticsX",
    "EnableLiveDebuggingX", "SetComputeShaderLaunchParametersX", "Barrier", "OMSetFrontAndBackStencilRef", "AllocateFromCommandAllocatorX", "RehydrateRaytracingAccelerationStructureBatchedX",
];

pub const D3D12_COUNTER_SET: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "GetPrivateData", "SetPrivateData", "SetPrivateDataInterface",
    "SetName", "GetDevice", "GetCounterDataSizeX", "RetrieveCounterDataX",
];

pub const D3D12_TOOLS: &[&str] = &[
    "QueryInterface", "AddRef", "Release", "EnableShaderInstrumentation", "ShaderInstrumentationEnabled",
];

pub const D3D12_SHARING_CONTRACT: &[&str] = &[
    "BeginCapturableWork", "EndCapturableWork", "Present", "SharedFenceSignal",
];

pub const D3D12_VIRTUALIZATION_GUEST_DEVICE: &[&str] = &[
    "CreateFenceFd", "ShareWithHost",
];

pub const D3D12_DEBUG1: &[&str] = &[
    "EnableDebugLayer", "SetEnableGPUBasedValidation", "SetEnableSynchronizedCommandQueueValidation",
];

pub const D3D12_DEBUG2: &[&str] = &[
    "EnableDebugLayer", "SetEnableGPUBasedValidation", "SetEnableSynchronizedCommandQueueValidation", "SetGPUBasedValidationFlags",
];

pub const D3D12_DEBUG3: &[&str] = &[
    "EnableDebugLayer", "SetEnableGPUBasedValidation", "SetEnableSynchronizedCommandQueueValidation", "SetGPUBasedValidationFlags", "SetEnableGPUBasedValidation", "SetEnableSynchronizedCommandQueueValidation",
    "SetGPUBasedValidationFlags",
];

pub const D3D12_DEBUG4: &[&str] = &[
    "EnableDebugLayer", "SetEnableGPUBasedValidation", "SetEnableSynchronizedCommandQueueValidation", "SetGPUBasedValidationFlags", "SetEnableGPUBasedValidation", "SetEnableSynchronizedCommandQueueValidation",
    "SetGPUBasedValidationFlags", "DisableDebugLayer",
];

pub const D3D12_DEBUG5: &[&str] = &[
    "EnableDebugLayer", "SetEnableGPUBasedValidation", "SetEnableSynchronizedCommandQueueValidation", "SetGPUBasedValidationFlags", "SetEnableGPUBasedValidation", "SetEnableSynchronizedCommandQueueValidation",
    "SetGPUBasedValidationFlags", "DisableDebugLayer", "SetEnableAutoName",
];

pub const D3D12_DEBUG6: &[&str] = &[
    "EnableDebugLayer", "SetEnableGPUBasedValidation", "SetEnableSynchronizedCommandQueueValidation", "SetGPUBasedValidationFlags", "SetEnableGPUBasedValidation", "SetEnableSynchronizedCommandQueueValidation",
    "SetGPUBasedValidationFlags", "DisableDebugLayer", "SetEnableAutoName", "SetForceLegacyBarrierValidation",
];

pub const D3D12_DEBUG_COMMAND_LIST: &[&str] = &[
    "AssertResourceState", "GetFeatureMask", "SetFeatureMask",
];

pub const D3D12_DEBUG_COMMAND_LIST1: &[&str] = &[
    "AssertResourceState", "GetFeatureMask", "SetFeatureMask", "AssertResourceState", "GetDebugParameter", "SetDebugParameter",
];

pub const D3D12_DEBUG_COMMAND_LIST2: &[&str] = &[
    "AssertResourceState", "GetFeatureMask", "SetFeatureMask", "AssertResourceState", "GetDebugParameter", "SetDebugParameter",
    "GetDebugParameter", "SetDebugParameter",
];

pub const D3D12_DEBUG_COMMAND_QUEUE: &[&str] = &[
    "AssertResourceState",
];

pub const D3D12_DEBUG_DEVICE: &[&str] = &[
    "GetFeatureMask", "ReportLiveDeviceObjects", "SetFeatureMask",
];

pub const D3D12_DEBUG_DEVICE1: &[&str] = &[
    "GetFeatureMask", "ReportLiveDeviceObjects", "SetFeatureMask", "GetDebugParameter", "ReportLiveDeviceObjects", "SetDebugParameter",
];

pub const D3D12_DEBUG_DEVICE2: &[&str] = &[
    "GetFeatureMask", "ReportLiveDeviceObjects", "SetFeatureMask", "GetDebugParameter", "ReportLiveDeviceObjects", "SetDebugParameter",
    "GetDebugParameter", "SetDebugParameter",
];

